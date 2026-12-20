<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Browser automation

Start a separate automation process with the Electron executable.

```sh
FLOWMUX_WEBDRIVER_SERVER=127.0.0.1:4444 flowmux-desktop
```

On macOS use `Flowmux.app/Contents/MacOS/FlowmuxDesktop`. On Windows set
`$env:FLOWMUX_WEBDRIVER_SERVER = '127.0.0.1:4444'` in PowerShell before launching
`Flowmux.exe`. Each session gets temporary Chromium windows, isolated from the
desktop profile. Closing the session discards cookies and site data. The endpoint
accepts numeric loopback addresses only and rejects browser origins. Local
processes can control its windows. Stop the server after use.

## Selenium

With Selenium installed in your Python environment:

```python
from selenium import webdriver
from selenium.webdriver.common.by import By
from selenium.webdriver.common.keys import Keys
from selenium.webdriver.common.options import ArgOptions as Options

options = Options()
options.set_capability("browserName", "Flowmux")
driver = webdriver.Remote("http://127.0.0.1:4444", options=options)
try:
    driver.get("https://example.com")
    print(driver.find_element(By.TAG_NAME, "h1").text)
    # On a page containing a form:
    # field = driver.find_element(By.CSS_SELECTOR, "input[name=q]")
    # field.click()
    # field.send_keys("검색어", Keys.ENTER)
finally:
    driver.quit()
```

## Compatibility limits

Use `browserName` set to `Flowmux`. The built-in WebDriver server supports a subset
of the protocol. Frames, shadow roots, alerts, uploads, cookie writes, window sizing
and pointer actions return `unsupported operation`. See the [desktop verification
suite](../apps/desktop/test/webdriver-ui.cjs) for exercised commands.
