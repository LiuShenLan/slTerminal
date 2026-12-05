# slTerminal shell integration — PowerShell
# 注入 OSC 7 (CWD) + OSC 9;9 (ConEmu CWD) + OSC 133 (命令边界)
# 通过 -EncodedCommand 内联执行，不写磁盘

# UTF-8 编码修复（中文 Windows GBK/936 必须）
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
& chcp 65001 > $null

$esc = "$([char]0x1b)"

function Write-Osc($code, $text) {
    $Host.UI.Write("$esc]$code;$text$esc\")
}

function Update-Cwd {
    $cwd = $PWD.ProviderPath
    $uri = "file://$($cwd -replace '\\','/')"
    Write-Osc 7 $uri
    Write-Osc "9;9" $cwd
}

function Send-PrePrompt { Write-Osc 133 A }

# 只有真实发出过 C 才允许发 D；空提示符重绘与注入命令不得伪造完成边界。
$global:sltermCommandStarted = $false

function Send-CommandDone($code) {
    if ($global:sltermCommandStarted) {
        $global:sltermCommandStarted = $false
        Write-Osc "133;D" $code
    }
}

# 保存原始 prompt，用 OSC 133 包裹
$originalPrompt = $function:prompt

function prompt {
    # 保存 $? 和 LASTEXITCODE（调用原始 prompt 时会污染）
    $origDollarQuestion = $global:?
    $origLastExitCode = $global:LASTEXITCODE

    Send-CommandDone $origLastExitCode
    Send-PrePrompt
    Update-Cwd
    # prompt 的返回值由宿主统一显示；把 133;B 拼在提示符返回值之后，
    # 避免独立 Write 先于返回值输出，或诱发 PSReadLine 再绘制提示符。
    $renderedPrompt = [string](& $originalPrompt)
    $promptOutput = "$renderedPrompt$esc]133;B$esc\"

    # 恢复 $? 和 LASTEXITCODE
    $global:LASTEXITCODE = $origLastExitCode
    if ($global:? -ne $origDollarQuestion) {
        if ($origDollarQuestion) { 1+1 } else { Write-Error '' -ErrorAction Ignore }
    }
    return $promptOutput
}

# Enter hook：只发射 OSC 133 C 执行边界；命令正文由可信行镜像与回显对账。
Set-PSReadLineKeyHandler -Chord Enter -ScriptBlock {
    $line = $null
    $cursor = 0
    [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$line, [ref]$cursor)
    if ($line -and $line.Trim()) {
        $global:sltermCommandStarted = $true
        Write-Osc 133 C
    }
    [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
}

Update-Cwd
Send-PrePrompt
