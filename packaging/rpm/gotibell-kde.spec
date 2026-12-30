# Built from the source archive of packaging/build.sh, which includes the Rust
# dependencies. The build needs no network.
%global app_id io.github.reanz1.gotibell
%global debug_package %{nil}

Name:           gotibell-kde
Version:        0.3.1
Release:        1%{?dist}
Summary:        Unofficial Gotify client for the KDE Plasma system tray
# The program is MIT. The rest covers the Rust libraries linked into it.
License:        MIT AND Apache-2.0 AND BSD-3-Clause AND ISC AND Unicode-3.0 AND Unlicense AND Zlib
URL:            https://github.com/Reanz1/gotibell
Source0:        gotibell-%{version}.tar.xz

BuildRequires:  cargo >= 1.95
BuildRequires:  cmake
BuildRequires:  gcc-c++
BuildRequires:  desktop-file-utils
BuildRequires:  libappstream-glib
BuildRequires:  qt6-qtbase-devel
BuildRequires:  qt6-qtdeclarative-devel

Requires:       hicolor-icon-theme
Requires:       qt6qml(org.kde.desktop)
Requires:       qt6qml(org.kde.kirigami)
Requires:       qt6qml(org.kde.layershell)

%description
Gotibell shows the messages of your Gotify server in the KDE Plasma system
tray and as desktop notifications. You need a Gotify server and a client
token. Gotibell is not affiliated with the Gotify project.

%prep
%autosetup -n gotibell-%{version}

%build
cargo build --release --locked --offline -p gotibell-kde

%install
./install.sh --prefix %{_prefix} --destdir %{buildroot}

%check
cargo test --release --locked --offline -p gotibell-core --lib
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
appstream-util validate-relax --nonet %{buildroot}%{_metainfodir}/%{app_id}.metainfo.xml

%files
%license %{_datadir}/licenses/%{name}/
%{_bindir}/gotibell-kde
%{_datadir}/applications/%{app_id}.desktop
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}-tray-*.svg
%{_metainfodir}/%{app_id}.metainfo.xml

%changelog
* Wed Dec 30 2026 Reanz1 <194187651+Reanz1@users.noreply.github.com> - 0.3.1-1
- Final application ID; sign in once more after the update
- Limits for very large messages, tables and images

* Mon Dec 28 2026 Reanz1 <194187651+Reanz1@users.noreply.github.com> - 0.3.0-1
- Six tray icons to choose from, in colour or in the colour of the panel

* Mon Dec 28 2026 Reanz1 <194187651+Reanz1@users.noreply.github.com> - 0.2.1-1
- New logo and tray icons

* Mon Dec 28 2026 Reanz1 <194187651+Reanz1@users.noreply.github.com> - 0.2.0-1
- Option to accept a self-signed certificate

* Mon Dec 28 2026 Reanz1 <194187651+Reanz1@users.noreply.github.com> - 0.1.0-1
- First version
