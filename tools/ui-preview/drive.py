import asyncio, sys
from playwright.async_api import async_playwright

URL = "file:///home/claude/parrot-clone/tools/ui-preview/preview.html"
OUT = "/home/claude/parrot-clone/tools/ui-preview"

async def main():
    async with async_playwright() as p:
        b = await p.chromium.launch()
        pg = await b.new_page(viewport={"width": 440, "height": 760})
        errors = []
        pg.on("pageerror", lambda e: errors.append(str(e)))
        pg.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
        dialogs = []
        pg.on("dialog", lambda d: (dialogs.append(d.message), asyncio.ensure_future(d.dismiss())))
        await pg.goto(URL)
        await pg.wait_for_selector("header.top")
        text = lambda: pg.inner_text("#app")
        assert "Sign in with browser" in await text(), await text()
        assert "Update 0.1.1 is available." in await text()
        await pg.screenshot(path=f"{OUT}/1-signed-out.png")

        await pg.click("text=Sign in with browser")
        await pg.wait_for_selector("text=Finish signing in in your browser.")
        await pg.wait_for_selector("text=Register this computer", state="attached")
        await pg.wait_for_selector("button:has-text('Register this computer')")
        await pg.click("button:has-text('Register this computer')")
        await pg.wait_for_selector("text=Choose a phone to connect.")
        t = await text()
        assert "Pixel 8" in t and "No hands-free calling" in t
        # hostile device name must render as text, never as markup
        assert await pg.locator("#app img[src='x']").count() == 0
        assert "<img src=x onerror=alert(1)> Headset" in t
        await pg.screenshot(path=f"{OUT}/2-phones.png")
        assert "null" not in t and "undefined" not in t, t
        sw = await pg.evaluate("[document.documentElement.scrollWidth, window.innerWidth]")
        assert sw[0] <= sw[1], ("horizontal overflow", sw)
        box = await pg.locator("header.top button").bounding_box()
        assert box["x"] + box["width"] <= 440, box

        # non-capable phone's Connect button is disabled
        assert await pg.locator("li:has-text('Headset') button:has-text('Connect')").is_disabled()
        await pg.click("li:has-text('Pixel 8') button:has-text('Connect')")
        await pg.wait_for_selector("text=Connected to Pixel 8.")
        await pg.check("label:has-text('Answer automatically') input")
        await pg.check("label:has-text('Route calls to Parrot') input")
        await pg.evaluate("window.__mock.simulateCall('incoming')")
        await pg.wait_for_selector(".pill.ring:has-text('Incoming call')")
        await pg.screenshot(path=f"{OUT}/3-connected-incoming.png")
        await pg.evaluate("window.__mock.simulateCall('idle')")

        calls = await pg.evaluate("window.__calls.map(c => c[0])")
        for need in ["desktop_login","desktop_prepare_device","desktop_connect_phone","desktop_set_auto_answer","desktop_stop_accessory_calls"]:
            assert need in calls, (need, calls)
        await pg.click("button:has-text('Disconnect')")
        await pg.wait_for_selector("text=Choose a phone to connect.")
        assert await pg.locator("label:has-text('Route calls') input").count() == 0
        await pg.click("button:has-text('Sign out')")
        await pg.wait_for_selector("text=Sign in with browser")

        # dark mode render
        await pg.emulate_media(color_scheme="dark")
        await pg.screenshot(path=f"{OUT}/4-dark.png")
        assert not dialogs, dialogs
        assert not errors, errors
        print("UI flow OK; calls:", len(calls))
        await b.close()
asyncio.run(main())
