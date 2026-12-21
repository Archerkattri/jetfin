# Jetfin for Roku

Jetfin is an independent Jellyfin client. The channel uses Roku SceneGraph and the native Roku player. It connects directly to the Jellyfin server you enter on the TV.

## Build the sideload ZIP

From the repository root, with PowerShell and Python 3.8 or later installed:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging/roku/package_roku.ps1
```

The script writes `packaging/roku/dist/jetfin-roku-1.0.12.zip` and `jetfin-roku-1.0.12.zip.sha256`. The ZIP has fixed metadata and file order. It contains the manifest, channel source, components and artwork at its root. The script checks asset references, PNG structure and dimensions, XML component/interface/callback wiring, any bundled JSON, BrightScript block and procedure structure (a static check, not Roku's compiler), and the archive CRCs.

The PNGs are checked in. To regenerate them, use Python with Pillow 10.1 or later and run `python packaging/roku/build_art.py`.

## Sideload in free Developer Mode

1. Put your computer and Roku on the same network. On the Roku remote, press **Home** three times, **Up** twice, then **Right**, **Left**, **Right**, **Left**, **Right**.
2. On the TV, note the displayed address, enable the Development Application Installer, accept Roku's agreement, and set a developer password. The Roku restarts.
3. Open `http://<roku-ip>` on your computer. Sign in as `rokudev` with the developer password. Upload the ZIP in the Development Application Installer and select **Install**. Roku has one sideload slot. Installing Jetfin replaces the current sideloaded app.
4. In Jetfin, select **Server Address** and enter your Jellyfin URL, including its port and base path when applicable. Use HTTPS with a certificate Roku trusts. Plain `http://` is accepted only for loopback, link-local, or private RFC 1918/LAN addresses; `.local` and public hosts require HTTPS. HTTP still sends credentials and media over the network without encryption, so use it only on a trusted LAN.
5. Select **Sign In** and enter your Jellyfin username and password, or select **Quick Connect** and approve the displayed code in a signed-in Jellyfin client (the code expires after 120 seconds; request a new one if it lapses). The server address is remembered to prefill the next launch; you sign in again each launch.

Passwords are used for sign-in only and are never persisted. The session token is held only in memory and is cleared on **Profile → Sign Out** (which also requests logout from Jellyfin), session expiry, and channel exit; no access token is written to the Roku registry, which is ordinary device-local storage rather than an encrypted vault. Artwork is fetched through an authenticated task to session-scoped temporary files. [Roku developer setup](https://developer.roku.com/dev/docs/developer-setup) · [Roku registry](https://developer.roku.com/dev/docs/roregistry)

## Use the remote

From the navigation bar, press **Down** to enter the poster rows. Use the D-pad to browse, **OK** for details and **Play** for playback from the last position. **Options** returns focus from the rows to the navigation bar. On a title, **Play** starts at the beginning, **Resume** uses the saved position, and **Mark Watched** or **Mark Unwatched** updates Jellyfin. The native Roku player handles pause and seeking. **Back** stops playback, closes the current view, or exits from the home or connection screen.

Playback negotiates H.264/AAC MP4 Direct Play (accepting grouped media containers and non-GUID media source IDs) and H.264/AAC HLS fallback. Transcode URLs may be relative or same-origin absolute; credential query keys such as `api_key` and `token` are stripped and authentication is sent in headers. Availability depends on the file, Roku hardware and the Jellyfin server's transcoding settings. Use a movie or episode with a known compatible source for the first Direct Play check, then a file that requires HLS to exercise fallback. Confirm resume, seek, paused progress, and stop in the Jellyfin dashboard. Playback position is captured on a normal `stopped` state as well as finish/error, and near-end stops report the full runtime.

## Deep linking

Jetfin accepts `contentId` and `mediaType` at launch and in a running channel. Use a Jellyfin item ID (UUID or 32 hexadecimal characters) from the signed-in server. `movie`, `episode`, and `shortFormVideo` start playback. `series` and `season` open the corresponding collection. A link received while signed out is held until sign-in for that launch.

With the sideloaded app installed, substitute a real item ID and the Roku address:

```powershell
curl.exe -X POST "http://<roku-ip>:8060/launch/dev?contentId=<jellyfin-item-id>&mediaType=movie"
curl.exe -X POST "http://<roku-ip>:8060/input/dev?contentId=<jellyfin-item-id>&mediaType=episode"
```

Use the Roku Remote Tool if the device's network settings restrict ECP. Test cold and warm launch, a missing item, and launch while signed out. [Roku deep linking](https://developer.roku.com/dev/docs/implementing-deep-linking)

## Roku Streaming Store submission checklist

- [ ] Enroll with a free Roku developer account and create a public app in the Developer Dashboard.
- [ ] Sideload the ZIP on physical Roku hardware and exercise setup, D-pad focus, browsing, both playback paths, playback reporting, and deep linking. Check a Roku set to HD as well as FHD.
- [ ] Prepare the listing, artwork, screenshots, privacy policy, and support details. Provide a separate review server/account and test item IDs privately in the certification workflow.
- [ ] Generate or load the channel's signing key on an account-linked Roku. Use the Development Application Installer's **Packager** tab to produce the signed `.pkg`. Keep the developer ID and key credentials for future updates.
- [ ] Upload the signed `.pkg`, complete Static Analysis and App Behavior Analysis, and submit for review. Store availability depends on Roku certification and approval.

[Developer enrollment](https://developer.roku.com/dev/docs/development-setup) · [Roku packaging](https://developer.roku.com/dev/docs/packaging-channels) · [Publishing](https://developer.roku.com/dev/docs/channel-publishing-guide) · [Certification](https://developer.roku.com/dev/docs/certification-overview)
