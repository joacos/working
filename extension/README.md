# Open Meet in Working

Opens Google Meet calls from the browser in Working, on macOS. macOS lets only Google's own apps take `meet.google.com` links, so this extension passes a meeting's page on as a `working://meet/<code>` link.

1. Put `Working.app` in Applications and open it once, so macOS learns of its links.
2. In Chrome, Edge, Brave, or Arc, open the extensions page (`chrome://extensions`), turn on **Developer mode**, choose **Load unpacked**, and pick this folder. In Orion, turn on Chrome extensions in Settings and install it from disk.
3. Open a meeting. The browser asks once whether to open Working; Working asks before it joins.

**Join in the browser** on the page keeps a meeting there. Meetings Working itself sends to the browser stay there too.
