Okcord: Vencord's plugins for Discord Phoenix, Windows x64
Okcord: плагины Vencord для Discord Phoenix, Windows x64

RU
Нужен Discord Phoenix, новый Discord на Rust. На обычный (старый) Discord мод не действует.
Моды нарушают правила Discord, аккаунт могут заблокировать. Бери запасной.

1. Распакуй архив целиком в любую папку.
2. Закрывать Discord не надо, скрипты сделают это сами. Звонок при этом оборвётся.
3. try-once.bat   запустит Discord с модом один раз, файлы Discord не меняются. Начни с него.
   install.bat    поставит мод насовсем. Кладёт version.dll рядом с Discord.exe и меняет в нём один байт.
   uninstall.bat  уберёт мод и вернёт всё как было.
4. Настройки Discord, раздел Okcord, Plugins. Включай плагины по одному.
   Первый запуск может быть секунд на 10 дольше.

Свои плагины: там же, кнопка Install from Link, нужна ссылка на плагин с GitHub.
Плагин может читать твои сообщения, ставь только от тех, кому доверяешь.

Мод обновляется сам, новая версия включается при следующем запуске Discord.
Выключить: Настройки, Updater.
После обновления Discord мод может пропасть, тогда запусти install.bat ещё раз.
Windows может предупредить о неизвестном издателе: файлы не подписаны.
Если Discord вылетает, запусти uninstall.bat и напиши баг, приложи %LOCALAPPDATA%\Okcord\okcord.log.
Перед отправкой просмотри лог сам.
Стояла старая сборка с equicord-inject.exe? Сначала удали её: equicord-inject.exe --uninstall

EN
You need Discord Phoenix, the new Discord in Rust. It does nothing for the old client.
Client mods are against Discord's terms, an account can be disabled. Use a spare one.

1. Unpack the whole archive into any folder.
2. You need not close Discord, the scripts do. A call ends then.
3. try-once.bat   starts Discord with the mod once and changes no Discord files. Begin with it.
   install.bat    installs the mod: version.dll next to Discord.exe, and one byte changed in it.
   uninstall.bat  removes the mod and restores the file.
4. Discord settings, Okcord, Plugins. Turn plugins on one by one.

Custom plugins: same page, Install from Link takes a link to a plugin on GitHub.
A plugin can read your messages, only install what you trust.

The mod updates itself, the new version runs from the next start of Discord on.
To turn that off: Settings, Updater.
If an update of Discord removes the mod, run install.bat again.
Windows may warn about an unknown publisher, the files are not signed.
If Discord crashes, run uninstall.bat and report it with %LOCALAPPDATA%\Okcord\okcord.log. Read the log before you post it.

Bugs, source, GPL-3.0: https://github.com/Kefisto/okcord
