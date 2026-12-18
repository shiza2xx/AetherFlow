#ifndef Payload
  #error Payload must be an absolute path to the native executable
#endif
#ifndef ProductVersion
  #error ProductVersion must be set for each build
#endif
#ifndef PackageDir
  #error PackageDir must be set for each build
#endif

[Setup]
; Distinct app/shortcut identities keep installed Electron and Rust previews separate.
AppId={{12EFBF5D-943E-493A-9DCE-0891A27B83AF}
AppName=AetherFlow Native
AppVersion={#ProductVersion}
AppPublisher=AetherFlow
AppPublisherURL=https://github.com/shiza2xx/AetherFlow
DefaultDirName={localappdata}\Programs\AetherFlow Native
DefaultGroupName=AetherFlow Native
UninstallDisplayName=AetherFlow Native
UninstallDisplayIcon={app}\aetherflow-desktop.exe
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
CloseApplications=yes
RestartApplications=no
OutputDir={#PackageDir}
OutputBaseFilename=AetherFlow-Native-{#ProductVersion}-Windows-x64-Setup
SetupIconFile=..\..\assets\AetherFlow-ANSI.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Files]
Source: "{#Payload}"; DestDir: "{app}"; DestName: "aetherflow-desktop.exe"; Flags: ignoreversion
Source: "..\..\..\LICENSE"; DestDir: "{app}"

[Icons]
Name: "{userprograms}\AetherFlow Native"; Filename: "{app}\aetherflow-desktop.exe"; WorkingDir: "{app}"
