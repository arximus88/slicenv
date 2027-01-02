# RPM із готового дерева tools/package.sh (stage): rpmbuild -bb --define "stagedir …".
# Збірка з джерел для COPR/Fedora — окремий spec з %cargo_* макросами (див. packaging/README.md).
%global debug_package %{nil}
%global __brp_strip %{nil}
%global __brp_check_rpaths %{nil}
%{!?pkgversion: %global pkgversion 0.3.0}
%global _docdir_fmt %{name}

Name:           slicenv
Version:        %{pkgversion}
Release:        1%{?dist}
Summary:        3D printing slicer front-end (OrcaSlicer / Bambu Studio engines)
License:        AGPL-3.0-or-later
Packager:       Borys Kharchenko <7512615+arximus88@users.noreply.github.com>
ExclusiveArch:  x86_64
# Автоматичні Requires за sonames (libxkbcommon, libxcb…) генерує rpmbuild. Решта — runtime:
# Vulkan-loader і libwayland відкриваються через dlopen, python3 запускає менеджер рушіїв.
# Саме sonames, не назви пакетів: у Fedora це vulkan-loader/libwayland-client, в openSUSE —
# libvulkan1/libwayland-client0, і назви Fedora там не розв’язуються.
Requires:       libvulkan.so.1()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Requires:       python3 >= 3.10
Requires:       curl
Requires:       tar
Requires:       xdg-utils
Recommends:     squashfs-tools
Recommends:     mesa-vulkan-drivers

%description
Slicenv arranges and orients models on build plates, edits print, filament and
printer profiles and drives OrcaSlicer or Bambu Studio command-line engines to
produce G-code, with a fast GPU preview. Includes slicenv-mcp, an MCP server
for AI agents. Slicing engines and the proprietary Bambu network plugin are
not included; they are downloaded on demand, the plugin only with consent.

%prep
cp %{stagedir}/usr/share/doc/slicenv/LICENSE .

%build

%install
mkdir -p %{buildroot}
cp -a %{stagedir}/usr %{buildroot}/
# Ліцензії — через %%license з власного каталогу.
rm -f %{buildroot}%{_docdir}/%{name}/LICENSE

%files
%license LICENSE
%{_bindir}/slicenv
%{_bindir}/slicenv-mcp
%{_datadir}/applications/app.borys.slicenv.desktop
%{_datadir}/metainfo/app.borys.slicenv.metainfo.xml
%{_datadir}/icons/hicolor/*/apps/app.borys.slicenv.*
%doc %{_docdir}/%{name}

%changelog
* Sat Jan 02 2027 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.3.0-1
- Layers before slicing, new layer and move sliders, pause or filament change at a layer, the current print in 3D, printing ready .gcode.3mf files, X-ray and other view modes, five more interface languages, notice of a new version, experimental own slicing engines and several computers in one Claude connector.
* Tue Dec 29 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.2.0-1
- Shorter first run and recent files, unsaved work kept on exit, model fit and overlap checks, one print time everywhere, faster G-code, Photo and 3MF loading, filament catalog, background mode with a tray icon, experimental connection to Claude 3D Builds, new MCP tools and Ukrainian translations for engine settings.
* Tue Dec 15 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.8-1
- Model library with details panel and drag to plate, fully offline mode, custom printers, preset save/duplicate/compare/JSON import and export, Edit in SolidCraft with model reload, contour-aware arrange, dual-color Silk in Photo mode, system language on first start.
* Sat Nov 28 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.7-1
- My printers and My filaments, printer block and filament color on Prepare, settings checks before slicing, negative parts and group dragging, Photo preview materials, Windows "Open with", new MCP tools, new icon.
* Thu Nov 12 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.6-1
- Reworked Send to printer dialog with a printer picker; rounded window corners and native-looking window buttons on GNOME; new tab button.
* Thu Nov 12 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.5-1
- GNOME window buttons and title bar actions follow system settings; camera error is localized; new screenshots.

* Wed Nov 11 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.4-1
- GNOME look (Adwaita palette, header bar, tabs); engine installation stays visible and can be cancelled.

* Wed Nov 11 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.3-1
- OrcaSlicer 2.5 profiles are read from the package cache; clearer no-engine and no-printer states.

* Wed Nov 11 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.2-1
- Engine log lines reporting no substitutions are no longer shown as warnings.

* Wed Nov 11 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.1-1
- Project tabs, floating project bar, printer connections, plugin logging, print routing and interface contrast.

* Fri Nov 06 2026 Borys Kharchenko <7512615+arximus88@users.noreply.github.com> - 0.1.0-1
- Перший пакет.
