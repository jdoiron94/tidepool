data_conf = configuration_data()
data_conf.set('app_id', app_id)
data_conf.set('bindir', bindir)

# GNOME only shows notifications from apps with a launcher.
desktop_file = configure_file(
  input: '@0@.desktop.in'.format(app_id),
  output: '@0@.desktop'.format(app_id),
  configuration: data_conf,
  install: true,
  install_dir: datadir / 'applications',
)

# Lets a click on a notification start Tidepool when it isn't running.
configure_file(
  input: '@0@.service.in'.format(app_id),
  output: '@0@.service'.format(app_id),
  configuration: data_conf,
  install: true,
  install_dir: datadir / 'dbus-1' / 'services',
)

install_data(
  'icons/hicolor/scalable/apps/@0@.svg'.format(app_id),
  install_dir: datadir / 'icons' / 'hicolor' / 'scalable' / 'apps',
)

# The monochrome icon for the tray, which GNOME recolours to suit the top bar (ADR-0017).
install_data(
  'icons/hicolor/symbolic/apps/@0@-symbolic.svg'.format(app_id),
  install_dir: datadir / 'icons' / 'hicolor' / 'symbolic' / 'apps',
)

# The icon's shell is from Fluent Emoji, whose MIT License has to go with it.
install_data(
  'icons/fluent-emoji-LICENSE',
  install_dir: datadir / 'licenses' / app_id,
)

# What software centres such as GNOME Software and Flathub show about Tidepool.
metainfo_file = configure_file(
  input: '@0@.metainfo.xml.in'.format(app_id),
  output: '@0@.metainfo.xml'.format(app_id),
  configuration: data_conf,
  install: true,
  install_dir: datadir / 'metainfo',
)

desktop_file_validate = find_program('desktop-file-validate', required: false)
if desktop_file_validate.found()
  test('validate-desktop-file', desktop_file_validate, args: [desktop_file])
endif

appstreamcli = find_program('appstreamcli', required: false)
if appstreamcli.found()
  test(
    'validate-metainfo',
    appstreamcli,
    args: ['validate', '--no-net', '--explain', metainfo_file],
  )
endif
