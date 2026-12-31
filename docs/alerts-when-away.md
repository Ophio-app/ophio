<!-- SPDX-License-Identifier: Apache-2.0 -->
# Alerts when away

**Alerts when away** lets your Android phone receive Øphio notifications even when it can't reach your computer directly. For example, it can help when you're on mobile data without Tailscale. Your computer and phone still need to be able to reach the push server. If the direct connection already works everywhere you need it, you can leave this off. It isn't supported on iPhone yet.

## What happens when you leave the app

Øphio can pause its idle screen connection after you switch away and reconnect when you return. Work on the computer keeps running. A short app switch or an operation that still needs the connection can keep it open.

On Android, the screen connection pauses only when background alerts are on and their service is looking after that computer. If alerts are off, or Android stops the service, the screen connection stays open or reconnects so the app can still deliver notifications while it is in the background. Background alerts use a separate connection. If your phone can still reach the computer, questions and requests for permission can come through even when the screen connection is paused. **Alerts when away** gives Android another way to get them when the direct connection is out of reach.

Some questions let you reply in the notification. The reply uses a connection of its own, so you don't have to open Øphio, but the phone must be able to reach the computer to send it. A push alert can arrive even when that reply can't be sent. If the question has changed or has already been answered, open Øphio to see what's current. For a request for permission, tap the notification to open Øphio and review the request; there is no approval button in the notification.

On iPhone, Øphio can also reconnect its screen when you return, but iOS can suspend the app in the background. Don't count on alerts arriving while the app is closed, and **Alerts when away** isn't available there. An isolated companion test checks the separate connection and question replies, not the timing of the phone's native background behavior or delivery while away on iPhone.

## Set up alerts on Android

1. Install [ntfy from F-Droid](https://f-droid.org/packages/io.heckel.ntfy/) or [Google Play](https://play.google.com/store/apps/details?id=io.heckel.ntfy). ntfy is a free app that delivers messages from a push server to Øphio, using a system called UnifiedPush.
2. In Øphio, open **Settings › Notifications**. Make sure alerts are on, then turn on **Alerts when away**. The switch is off by default and greyed out while alerts are off.
3. If you have more than one push app installed, choose **ntfy**. Leave Øphio connected long enough for each paired computer to accept its new push address. Settings shows the result for each computer.

### Use the public ntfy server

You don't need to run a server or create an account to use [ntfy.sh](https://ntfy.sh). Leave ntfy's **Default server** setting unchanged, or set it to `https://ntfy.sh` if you've changed it before.

### Run your own ntfy server

You need a server address that both your computer and phone can reach over HTTPS. This Docker example runs ntfy on port 8080 on the server itself. An HTTPS proxy such as Caddy or nginx should accept connections at `https://ntfy.example.com` and pass them to `http://127.0.0.1:8080`. Replace `ntfy.example.com` with your own hostname. Set up the proxy and its HTTPS certificate before using the address in the app. The certificate must be one that devices trust by default, such as a free certificate from Let's Encrypt or one Tailscale issues for your tailnet (`tailscale cert`). Your computer doesn't accept certificates from a private certificate authority.

```sh
docker run -d --name ntfy --restart unless-stopped \
  -p 127.0.0.1:8080:80 \
  -v ntfy-config:/etc/ntfy \
  -v ntfy-cache:/var/cache/ntfy \
  -e NTFY_BASE_URL=https://ntfy.example.com \
  -e NTFY_BEHIND_PROXY=true \
  -e NTFY_CACHE_FILE=/var/cache/ntfy/cache.db \
  binwiederhier/ntfy serve
```

ntfy's default access settings work with UnifiedPush: they let anyone who reaches the server read or publish to its topics. Øphio's alerts stay encrypted even with those defaults. If you lock down access to your server, the computer must still be able to publish without a login to the UnifiedPush topics. See ntfy's [installation guide](https://docs.ntfy.sh/install/#docker) and [configuration guide](https://docs.ntfy.sh/config/#unifiedpush) for more on HTTPS, proxies and restricting access.

In the ntfy app, open **Settings** and set **Default server** under **General** to your HTTPS address. Then turn on **Alerts when away** in Øphio. If you already had it on, turn it off and back on so Øphio gets new addresses from ntfy.

## What the push service can see

Your computer encrypts each message so only your phone can read it, and signs it so the phone can tell it came from that computer. Neither the push server nor the push app can read the alert or make up one your phone will accept. No Øphio-operated server is involved.

The push server can see:

- the randomly assigned push address each message is for, when it arrives, and its size, which is the same for every message;
- the internet address the message came from;
- its delivery urgency, which shows whether it's a new alert or a request to clear one;
- how long the server may hold it before delivering it (its time-to-live);
- your computer's push key, which is the same for every message from that computer, so the server can tell which messages came from the same computer;
- that the sender identifies itself as Øphio.

The push app on your phone sees the locked message and its urgency.

## Choose which push servers your computer can use

The computer already allows public HTTPS push servers. If you want to restrict it, set the `OPHIO_PUSH_SERVERS` environment variable for the Øphio companion on that computer, then restart the companion so it reads the new setting.

| Setting | What the computer allows |
| --- | --- |
| Unset | Any public HTTPS push server. |
| `off` | No push delivery from this computer. |
| A comma-separated list, such as `ntfy.example.com,ntfy.sh` | Only the exact hostnames on the list. A listed server can also be on your private network, as long as the phone can reach it and it uses HTTPS with a publicly trusted certificate, such as one from Let's Encrypt or Tailscale. |

The computer refuses push addresses without HTTPS, addresses longer than 2,048 characters, and servers on private or other non-public network addresses unless you explicitly list the hostname. It never follows redirects, so use the server's final HTTPS address.

## Check whether it is working

If Øphio can't find a push app, install ntfy and open it. If ntfy is already installed, check that **Enable UnifiedPush** is on in ntfy's settings. If Øphio finds several push apps, choose the one you want to use. Once an app is selected, Øphio shows a status for each computer:

| Status | What it means and what you can do |
| --- | --- |
| Working | The computer accepted its push address. No action is needed. |
| Waiting | Øphio is waiting for an address from the push app or for the computer to answer. Keep your phone online and reconnect it directly to the computer if it is out of reach. |
| Computer needs an update | Update Øphio on that computer. Its current version can't send alerts this way. |
| Off on the computer | That computer has push turned off. If you want it on, change `OPHIO_PUSH_SERVERS` on the computer and restart the companion. |
| Push server not allowed | The computer won't use this address. Check that the push app uses the right HTTPS server and that the computer allows it. |
| Push server refused alerts | The server rejected alerts from this computer. Check that it lets the computer publish, then tap **Try again**. |
| Push server unreachable | The computer couldn't reach the push server. Check the server address and whether the computer can reach it, then tap **Try again**. |
| Push app couldn't set up an address | Open the push app and check that it can reach the server it uses. Then tap **Try again**. |
| Another reason | This computer reported a reason the phone doesn't recognize. Check whether a newer Øphio app is available for your phone. |

**Try again** asks the push app for a fresh address for that computer. If the server stops recognizing an address, Øphio asks for a replacement automatically.

## Turn it off

Turn off **Alerts when away** in **Settings › Notifications**. Øphio asks the push app to drop its registrations and tells each paired computer to forget its push address. A computer that's out of reach gets that instruction when you reconnect. To stop just one computer from pushing, set `OPHIO_PUSH_SERVERS=off` on that computer and restart its companion. Direct alerts can still arrive normally.
