# Озвучивает фразы голосами Windows. Вход — JSON: [{file, voice, pitch, rate, text}]. Нужен Windows PowerShell 5.1.
param([Parameter(Mandatory)][string]$List)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
[void][Windows.Media.SpeechSynthesis.SpeechSynthesizer, Windows.Media, ContentType = WindowsRuntime]
[void][Windows.Storage.Streams.DataReader, Windows.Storage.Streams, ContentType = WindowsRuntime]
$asTask = [WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq "AsTask" -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' } | Select-Object -First 1
function Await($operation, [type]$type) { $task = $asTask.MakeGenericMethod($type).Invoke($null, @($operation)); $task.Wait(); $task.Result }

$voices = [Windows.Media.SpeechSynthesis.SpeechSynthesizer]::AllVoices
$synth = New-Object Windows.Media.SpeechSynthesis.SpeechSynthesizer
foreach ($line in (Get-Content -Raw -Encoding UTF8 $List | ConvertFrom-Json)) {
    $voice = $voices | Where-Object { $_.DisplayName -like "*$($line.voice)*" } | Select-Object -First 1
    if (-not $voice) {
        # английские голоса бывают только у старого движка
        Add-Type -AssemblyName System.Speech
        $old = New-Object System.Speech.Synthesis.SpeechSynthesizer
        $name = $old.GetInstalledVoices().VoiceInfo.Name | Where-Object { $_ -like "*$($line.voice)*" } | Select-Object -First 1
        if (-not $name) { throw "нет голоса $($line.voice)" }
        $old.SelectVoice($name)
        $old.SetOutputToWaveFile($line.file)
        $old.Speak($line.text)
        $old.Dispose()
        continue
    }
    $synth.Voice = $voice
    $text = [System.Security.SecurityElement]::Escape($line.text)
    $ssml = "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='$($voice.Language)'><prosody pitch='$($line.pitch)' rate='$($line.rate)'>$text</prosody></speak>"
    $stream = Await ($synth.SynthesizeSsmlToStreamAsync($ssml)) ([Windows.Media.SpeechSynthesis.SpeechSynthesisStream])
    $reader = New-Object Windows.Storage.Streams.DataReader ($stream.GetInputStreamAt(0))
    [void](Await ($reader.LoadAsync([uint32]$stream.Size)) ([uint32]))
    $bytes = New-Object byte[] $stream.Size
    $reader.ReadBytes($bytes)
    [IO.File]::WriteAllBytes($line.file, $bytes)
}
