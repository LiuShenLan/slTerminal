//! 更新安装的关闭守卫接线：预约只在统一关闭完成后保留。
//!
//! 更新提示 UI 的后台准备完成后经本模块入口排定安装；关闭被取消、失败
//! 或窗口销毁时守卫写回撤销，下一次启动不安装。

#[cfg(all(test, feature = "gpui-test-support"))]
use std::sync::Arc;

use gpui::{Context, Window};

use super::AppRoot;
use super::commands::AppRootError;
use crate::update_check::{UpdateAsset, UpdateCheckResult};
use crate::update_download::DownloadStatus;
use crate::update_download::handoff::UpdateInstallGuard;

/// 预约安装的启动结果：脏正文决定期间预约必须保留。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateInstallStart {
    /// 关闭已开始或同步完成，预约保持待定。
    Started,
    /// 尚缺正文决定；预约保留，等待用户在决定面完成后继续。
    NeedsDecision,
    /// 关闭被明确拒绝且未开出决定面；预约已撤销。
    Rejected,
}

/// 测试注入的预约端口；生产恒走真实分发形态与安装包就绪检查。
#[cfg(all(test, feature = "gpui-test-support"))]
pub(crate) type UpdateInstallArmHook =
    Arc<dyn Fn(&UpdateAsset) -> Result<UpdateInstallGuard, String>>;

impl AppRoot {
    /// 预约安装守卫；测试端口只替换持久文件根，关闭链仍走同一入口。
    fn arm_update_install(&self, asset: &UpdateAsset) -> Result<UpdateInstallGuard, String> {
        #[cfg(all(test, feature = "gpui-test-support"))]
        if let Some(arm) = &self.update_install_arm_for_test {
            return arm(asset);
        }
        UpdateInstallGuard::arm(crate::platform::dirs::local_dir(), asset)
    }

    /// 更新提示 UI 的后台回执入口：预约安装并启动统一关闭。
    ///
    /// 返回 `true` 表示关闭已开始推进；`false` 表示关闭未开始（例如用户
    /// 取消），守卫保持待定，用户显式放弃时调用 [`Self::cancel_update_install`]。
    pub(crate) fn begin_update_install(
        &mut self,
        result: UpdateCheckResult,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<UpdateInstallStart, AppRootError> {
        self.ensure_not_closing()?;
        let asset = result.asset.clone().ok_or(AppRootError::UpdateInstall)?;
        if self.update_install.is_some() {
            return Err(AppRootError::UpdateInstall);
        }
        self.update_install = Some(
            self.arm_update_install(&asset)
                .map_err(|_| AppRootError::UpdateInstall)?,
        );
        match self.request_close(window, cx) {
            super::CloseRequestResult::Completed | super::CloseRequestResult::Started => {
                self.update_install_resume = None;
                Ok(UpdateInstallStart::Started)
            }
            super::CloseRequestResult::Deferred => {
                self.update_install_resume = None;
                Ok(UpdateInstallStart::Started)
            }
            super::CloseRequestResult::Rejected(super::CloseRejectReason::DecisionRequired) => {
                // 保存/丢弃决定尚未取得：预约保留，决定完成后继续。
                self.update_install_resume = Some(result);
                Ok(UpdateInstallStart::NeedsDecision)
            }
            super::CloseRequestResult::Rejected(_) => {
                self.cancel_update_install();
                Ok(UpdateInstallStart::Rejected)
            }
        }
    }

    /// 关闭决定被用户取消：撤销预约并恢复更新提示，明确安装未进行。
    pub(super) fn cancel_update_install_and_reopen(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.update_install.is_none() {
            return Ok(());
        }
        let result = self.update_install_resume.take();
        self.cancel_update_install();
        let Some(result) = result else {
            return Ok(());
        };
        let stage = match result.asset.as_ref().map(crate::update_download::status) {
            Some(DownloadStatus::Ready { .. }) => super::update_prompt::UpdateStage::Ready,
            _ => super::update_prompt::UpdateStage::Available,
        };
        self.open_update_prompt(result, stage, window, cx)
    }

    /// 测试：替换预约端口；文件根由用例注入，不读写真实数据目录。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_update_install_arm_for_test(&mut self, arm: UpdateInstallArmHook) {
        self.update_install_arm_for_test = Some(arm);
    }

    /// 用户显式放弃安装：守卫释放并撤销预约。
    #[allow(dead_code)] // 消费点 = 更新提示 UI 的取消动作。
    pub(crate) fn cancel_update_install(&mut self) {
        self.update_install = None;
        self.update_install_resume = None;
    }

    /// 统一关闭 Completed：保留预约，下次启动执行安装。
    ///
    /// 提升失败返回错误并已撤销预约与记录失败证据，绝静默吞掉。
    pub(super) fn finish_update_install(&mut self) -> Result<(), String> {
        if let Some(guard) = self.update_install.take() {
            guard.install_scheduled()?;
        }
        Ok(())
    }
}
