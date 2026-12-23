# Vencord plugins in Okcord

State of all 168 plugins of Vencord 6955774 on Discord Phoenix, 2026-12-23, Windows x64. Checked with engine tests on mocked data and by
installing every hook into a mapped copy of the real Discord.exe (stable 2.0.101989). **158 of the plugins ran together in a live Discord on Windows, but only a few were tried one by one there, so "Full" can still be wrong.**

| State | Count | |
| --- | --- | --- |
| Full | 103 | Everything the original does that means something in Phoenix |
| Partial | 52 | The main purpose works, the listed part is missing |
| Not possible | 5 | Phoenix has no browser console, JavaScript debugger or React, and a crash ends its process |
| Not applicable | 8 | Only for the website, Vesktop or plugin developers |

## Partial

| Plugin | Missing |
| --- | --- |
| AddAttachments | Button on the message only. The edit box and pasting while editing have no hook |
| AlwaysAnimate | Nameplates and role gradients: no single check to patch, settings removed. Server and channel icons do not animate on Linux canary, those builders are refused |
| AutoDNDWhilePlaying | Goes by the activity, not the running games, so it needs activity sharing on |
| BetterFolders | No separate folder sidebar, so its four settings are hidden |
| BetterRoleContext | No menu on role headers in the member list. Edit Role goes through a `discord://` link, not checked |
| BetterRoleDot | Click on a dot to copy the color |
| BetterSearch | No suggestions while typing |
| BetterSessions | Not in Discord's Devices page, which has no hook. NEW goes away with a button |
| BetterSettings | organizeMenu: native rows cannot be put in a submenu. eagerLoad has nothing to preload. Both hidden |
| BetterUploadButton | Vencord opens the menu on right click |
| BlurNSFW | Shows on click, not on hover, and Phoenix fixes the strength |
| CallTimer | Not in the voice panel or the hover card of a voice row, neither has a hook. Users who joined before the start show no time when Discord sends no `connected_at` |
| ConsoleShortcuts | `find*`, `wp`, `fakeRender` and other webpack helpers, there is no webpack |
| CustomRPC | Upstream shows your own buttons on your own profile. The Phoenix card code I read draws them without checking whose profile it is, but I did not find where its list is filled, so this needs one look in a live client |
| EditUsers | No local image upload or image backup, no Save and Open Shop, no "Server" and "Original Poster" tags. Saved names show the next time Phoenix loads the user |
| Experiments | Developer menu on the help button, experiment links and playground embeds, all patches of web code. That the staff flag opens Phoenix's own menus is read from the binary, not seen |
| ExpressionManager | Remove from recents covers custom emojis and stickers only, no forum tag support |
| FakeProfileThemes | No color section inside the profile editor, the pickers and Copy 3y3 are in the plugin settings |
| FullSearchContext | Forward, Create Thread, Apps and Report, they need Phoenix's own dialogs. Add Reaction offers Unicode emoji only |
| GifProviderSwitcher | No `/tenor` command |
| IgnoreActivities | No toggle in the app launcher |
| ImplicitRelationships | Not a tab in Friends. People Discord has not loaded are only counted: Vencord fetches them with bulk member requests, which the rules forbid |
| MentionAvatars | Role icons in role mentions, mentions in the message box, round corners, server avatars. The avatar is drawn as an inline emoji, which is square |
| MessageLinkEmbeds | Shown as an embed, not as a real message, so no reactions, videos or nested previews |
| PermissionFreeWill | Phoenix checks onboarding again inside other requests, saving seems to be one, so its dialog can still come. The setting says so. Refuses on Linux |
| PictureInPicture | The button is on the message, not on the player, and the video starts from the beginning. Windows x64 only |
| PinDMs | The header sits on a category's first row, so a collapsed category keeps that row. Phoenix's list has no room for a row that is not a DM |
| PlatformIndicators | Phoenix draws the status dot itself |
| PreviewMessage | Attachments. Files waiting in the message box are only known to Phoenix, by a path the preview can't load |
| QuickReply | Going down past the newest message leaves the reply bar open, the close button's handler has no function of its own to call |
| RevealAllSpoilers | Works on the whole message row, not only on the spoiler itself. Opened spoilers stay open until the channel is loaded again. An edit puts the markers back |
| RoleColorEverywhere | Voice users, reactors list, poll results and mentions in the message box. Phoenix builds those names with the color baked in, each needs a hook of its own. Their settings are hidden |
| ServerInfo | Friends, blocked and ignored tabs list only members Discord has loaded. Vencord asks for all of them, a bulk request. I had written that request and took it out again, it is not in the patch |
| ShikiCodeblocks | Phoenix's grammar decides the tokens, no language name and icon. I removed the three settings that did nothing |
| ShowConnections | Links do not go through OpenInApp |
| ShowHiddenChannels | No muted style and no own screen for a hidden channel |
| ShowHiddenThings | Timeouts and mod view still work by faking Moderate Members in the client, so other moderator rows can show and will be refused by Discord |
| ShowMeYourName | Reply previews only for new messages, and voice, reactions and typing as before. Name effects and fonts are not drawn |
| SortFriendRequests | Not confirmed that Phoenix keeps READY's order in the Pending list. No hook on its rows for dates |
| SpotifyCrack | Listen along without Spotify Premium has no hook |
| SpotifyShareCommands | Reads your activity, so it needs Spotify shown as your status |
| StickerPaste | Shown as a button in the message box (send now, remove), not as a preview |
| SuperReactionTweaks | The limit of effects at once only makes further super reactions arrive as normal ones, the player itself is not hooked |
| ThemeAttributes | User variables work. The `data-` attributes need HTML elements, Phoenix has none |
| TypingIndicator | No tooltip with the names, no indicator on server icons. Off on Linux, the row there does not pass its locator |
| UserMessagesPronouns | No tooltip on the pronouns |
| USRBG | Voice tile background: no hook for the tile, setting removed |
| ValidUser | No name from the profile for users the user request fails for |
| ViewIcons | Clicking a banner in a profile: no hook. Phoenix opens avatars itself |
| VoiceChatDoubleClick | Broken: a click leaves the call at "Waiting for Voice Server" and a double click does not join. Phoenix shows the call before it asks, so the click itself has to be held. Leave it off |
| VoiceMessages | No noise suppression or echo switch, no reply, records from the default microphone only |
| WhoReacted | A click on an avatar reacts like the button, `clickableAvatars` is hidden. No tooltip or "+N" popout |

## Full

AccountPanelServerProfile, AlwaysExpandRoles, AlwaysTrust, AnonymiseFileNames, BetterGifAltText, BetterGifPicker, BetterYouTubeEmbeds, BiggerStreamPreview, CharacterCounter, ClearURLs, ClientTheme, ColorSighted, CopyEmojiMarkdown, CopyFileContents, CopyUserURLs, CustomCommands, CustomIdle, Dearrow, Decor, DirectFileDownload, DisableCallIdle, DontRoundMyTimestamps, FakeNitro, FavoriteEmojiFirst, FixCodeblockGap, FixImagesQuality, FixSpotifyEmbeds, ForceOwnerCrown, FriendInvites, GameActivityToggle, GifPaste, GreetStickerPicker, HideMedia, iLoveSpam, ImageFilename, ImageLink, ImageZoom, IrcColors, JumpToTop, KeepCurrentChannel, LoadingQuotes, MemberCount, MessageClickActions, MessageLatency, MessageLogger, MoreQuickReactions, MusicRichPresence, MutedServersActivityBadge, MutualGroupDMs, NewGuildSettings, NoBlockedMessages, NoF1, NoMaskedUrlPaste, NoMiddleClickPaste, NoMosaic, NoOnboardingDelay, NoPendingCount, NoProfileThemes, NoReplyMention, NoServerEmojis, NoSystemBadge, NotificationVolume, NoTypingAnimation, NoUnblockToJump, oneko, OnePingPerDM, OpenInApp, OverrideForumDefaults, PauseInvitesForever, PermissionsViewer, petpet, PlainFolderIcon, QuickMention, ReadAllNotificationsButton, RelationshipNotifier, ReplaceGoogleSearch, ReplyTimestamp, ReverseImageSearch, ReviewDB, SecretRingToneEnabler, SendTimestamps, ServerListIndicators, ShowAllMessageButtons, ShowTimeoutDuration, SilentMessageToggle, SilentTyping, SpotifyControls, StartupTimings, StreamerModeOnStream, TextReplace, Translate, TypingTweaks, Unindent, UnlockedAvatarZoom, UnsuppressEmbeds, UserVoiceShow, ValidReply, VcNarrator, VencordToolbox, ViewRaw, VoiceDownload, VolumeBooster, XSOverlay

## Not possible

ConsoleJanitor, CrashHandler, F8Break, NoDevtoolsWarning, ReactErrorDecoder

## Not applicable

DevCompanion, DisableDeepLinks, WebContextMenus, WebKeybinds, WebPWA, WebRichPresence (arRPC), WebScreenShare, WebScreenShareFixes
