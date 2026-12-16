# Run from the tagged checkout. Expand the ZIPs made by package.sh on Windows.
$ErrorActionPreference = 'Stop'
foreach ($target in 'x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc') {
    $name = "postden-$env:VERSION-$target"
    Expand-Archive -LiteralPath "archives/$name.zip" -DestinationPath unpacked
    # Avoid the WSL bash.exe that may come first on a Windows runner's PATH.
    & "$env:ProgramFiles/Git/bin/bash.exe" scripts/installer-windows.sh $target "unpacked/$name/postden.exe"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
