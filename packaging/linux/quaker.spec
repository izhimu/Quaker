Name: quaker
Version: %{quaker_version}
Release: 1
Summary: Desktop launcher for local development projects
# Upstream currently supplies no project-wide license declaration.
License: Unspecified
URL: https://github.com/izhimu/Quaker
Source0: quaker.tar.gz
Requires: /usr/bin/pkexec, /usr/bin/dnf, fontconfig, ca-certificates, hicolor-icon-theme, libvulkan.so.1()(64bit), libwayland-client.so.0()(64bit)

%description
Quaker groups local development projects, starts and stops services,
and displays their build and runtime logs.

%install
mkdir -p "%{buildroot}"
tar -xzf "%{SOURCE0}" -C "%{buildroot}"

%files
/usr/bin/quaker
/usr/share/applications/dev.quaker.desktop.desktop
/usr/share/icons/hicolor/scalable/apps/dev.quaker.desktop.svg
/usr/share/icons/hicolor/512x512/apps/dev.quaker.desktop.png
/usr/share/doc/quaker
/usr/share/quaker
