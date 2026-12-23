# Vencord plugins in Okcord

State of all 168 plugins of Vencord 6955774 on Discord Phoenix, 2026-12-23, Windows x64. Checked with engine tests on mocked data, by installing every hook into a mapped copy of the real Discord.exe (stable 2.0.101989), and with 158 of the plugins on together in a live Discord on Windows, in English and Russian. **About fifty were tried by hand there. The rest only passed the tests, so "Full" can still be wrong.**

| State | Count | |
| --- | --- | --- |
| Full | 113 | Everything the original does that means something in Phoenix |
| Partial | 42 | The main purpose works, the listed part is missing |
| Not possible | 5 | Phoenix has no browser console, JavaScript debugger or React, and a crash ends its process |
| Not applicable | 8 | Only for the website, Vesktop or plugin developers |

## Partial

| Plugin | Missing |
| --- | --- |
| AddAttachments | No button inside the edit box, the button is on the message. Pasting while editing works on Windows x64 only |
| AlwaysAnimate | Nameplates and role gradients animate as Phoenix decides. Server and channel icons do not animate on Linux canary |
| BetterFolders | No separate folder sidebar, so its four settings are hidden |
| BetterRoleContext | No menu on role headers in the member list. Edit Role opens the roles page, not the role itself |
| BetterRoleDot | In a profile a click anywhere on the role copies its color, and it does not while ClickableRoles is on |
| BetterSearch | No suggestions while typing |
| BetterSessions | No colored system icon and platform badge on a row. A new name is in the row's title once the page is opened again |
| BetterSettings | organizeMenu and eagerLoad have nothing to work on in Phoenix and are hidden |
| BlurNSFW | Shows on click, not on hover, and Phoenix fixes the strength |
| CallTimer | Not in the hover card of a voice user, the time is in the profile. Users who joined before the start show no time when Discord sends no `connected_at` |
| ConsoleShortcuts | `find*`, `wp`, `extract`, `fakeRender` and the patch helpers, there is no webpack |
| CustomRPC | The full profile leaves out your own buttons |
| EditUsers | Other servers, DMs and profiles show a changed name after their next load. No AVIF pictures, large GIFs become smaller or a still picture |
| Experiments | No developer menu on a help button. Whether experiment embeds show is not checked |
| ExpressionManager | Forum tag emojis cannot be cloned. Default emojis are removed from the recents in the plugin's settings, not in the picker |
| FakeNitro | While the stream quality bypass is on, Phoenix takes the account for Nitro, so it lets you write more than 2,000 characters and Discord refuses the message |
| FakeProfileThemes | The color pickers are in the plugin settings, not in the profile editor. The editor only has the Copy 3y3 button. The preview is a simple card |
| FullSearchContext | The Apps submenu |
| IgnoreActivities | No toggle in the app launcher |
| ImplicitRelationships | People Discord has not loaded are only counted: Vencord fetches them with bulk member requests, which the rules forbid |
| MentionAvatars | Pictures are square. No default icon for roles without one, no avatars in the message box |
| MessageLinkEmbeds | Shown as an embed, not as a real message, so no reactions, videos or nested previews |
| PermissionFreeWill | Phoenix checks onboarding once more while saving, so its dialog can still come. Refuses on Linux |
| PictureInPicture | The button is on the message, not on the player, and the video starts from the beginning. Windows x64 only |
| PinDMs | No drag and drop |
| PlatformIndicators | colorMobileIndicator is hidden, Phoenix draws the status dot itself |
| PreviewMessage | Does not know that a waiting file is marked as a spoiler. On Linux only the text |
| RevealAllSpoilers | Works on the whole message row, not only on the spoiler itself. Opened spoilers stay open until the channel is loaded again |
| RoleColorEverywhere | Reactors list, poll results and mentions in the message box, their settings are hidden |
| ServerInfo | The friends and blocked lists have only members Discord has loaded. Vencord asks for all of them with a bulk request, which the rules forbid |
| ShikiCodeblocks | No language name and icon, no line numbers |
| ShowHiddenChannels | The lock screen is a window over the chat, not a page in its place. The lock icon mode puts the lock in the channel's name |
| ShowHiddenThings | Still works by faking Moderate Members in the client, so other moderator rows can show and are refused by Discord |
| ShowMeYourName | The parts of a name share one color, the five color settings are hidden |
| SortFriendRequests | Not confirmed that the Pending list keeps the order. No dates on Linux, macOS and arm64 |
| SuperReactionTweaks | The limit of effects at once makes further super reactions arrive as normal ones |
| ThemeAttributes | The attributes are on the message text only, not on the whole row. No `--avatar-url` variables |
| USRBG | Voice tile background, the setting is hidden |
| ValidUser | The profile of a user nobody has loaded yet opens at the second try |
| ViewIcons | Opens on press, not on release. The banner of the large profile is not covered |
| VoiceMessages | The plugin's own window records from the default microphone, without noise suppression and echo switches |
| WhoReacted | A click on "+N" does not open a list. No tooltips while `clickableAvatars` is off |

## Full

AccountPanelServerProfile, AlwaysExpandRoles, AlwaysTrust, AnonymiseFileNames, AutoDNDWhilePlaying, BetterGifAltText, BetterGifPicker, BetterUploadButton, BetterYouTubeEmbeds, BiggerStreamPreview, CharacterCounter, ClearURLs, ClientTheme, ColorSighted, CopyEmojiMarkdown, CopyFileContents, CopyUserURLs, CustomCommands, CustomIdle, Dearrow, Decor, DirectFileDownload, DisableCallIdle, DontRoundMyTimestamps, FavoriteEmojiFirst, FixCodeblockGap, FixImagesQuality, FixSpotifyEmbeds, ForceOwnerCrown, FriendInvites, GameActivityToggle, GifPaste, GifProviderSwitcher, GreetStickerPicker, HideMedia, iLoveSpam, ImageFilename, ImageLink, ImageZoom, IrcColors, JumpToTop, KeepCurrentChannel, LoadingQuotes, MemberCount, MessageClickActions, MessageLatency, MessageLogger, MoreQuickReactions, MusicRichPresence, MutedServersActivityBadge, MutualGroupDMs, NewGuildSettings, NoBlockedMessages, NoF1, NoMaskedUrlPaste, NoMiddleClickPaste, NoMosaic, NoOnboardingDelay, NoPendingCount, NoProfileThemes, NoReplyMention, NoServerEmojis, NoSystemBadge, NotificationVolume, NoTypingAnimation, NoUnblockToJump, oneko, OnePingPerDM, OpenInApp, OverrideForumDefaults, PauseInvitesForever, PermissionsViewer, petpet, PlainFolderIcon, QuickMention, QuickReply, ReadAllNotificationsButton, RelationshipNotifier, ReplaceGoogleSearch, ReplyTimestamp, ReverseImageSearch, ReviewDB, SecretRingToneEnabler, SendTimestamps, ServerListIndicators, ShowAllMessageButtons, ShowConnections, ShowTimeoutDuration, SilentMessageToggle, SilentTyping, SpotifyControls, SpotifyCrack, SpotifyShareCommands, StartupTimings, StickerPaste, StreamerModeOnStream, TextReplace, Translate, TypingIndicator, TypingTweaks, Unindent, UnlockedAvatarZoom, UnsuppressEmbeds, UserMessagesPronouns, UserVoiceShow, ValidReply, VcNarrator, VencordToolbox, ViewRaw, VoiceChatDoubleClick, VoiceDownload, VolumeBooster, XSOverlay

## Not possible

ConsoleJanitor, CrashHandler, F8Break, NoDevtoolsWarning, ReactErrorDecoder

## Not applicable

DevCompanion, DisableDeepLinks, WebContextMenus, WebKeybinds, WebPWA, WebRichPresence (arRPC), WebScreenShare, WebScreenShareFixes
