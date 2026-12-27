# Slicenv for Claude

From Claude 3D Builds straight to your print plate. Claude designs the model, and [Slicenv](https://slicenv.borys.app) on your computer gets it ready to print. Claude exports the model, uploads it, lays the parts out on plates, sets the print settings you ask for, looks at the render, slices it and tells you the time, the filament and the warnings. When you change one part, it replaces only that part: the rest of the layout and your settings stay. You review the settings and start the print yourself: Claude has no printer commands.

## Set up

3D Builds is Anthropic's beta for paid Claude plans. Without it, the plugin also works with models that Claude makes in an ordinary chat or in Claude Code. Slicenv is an independent project and is not affiliated with Anthropic.

You need Slicenv 0.2.0 or newer on Linux, Windows or macOS. No account is needed.

1. Install the plugin. In Claude Code:

   ```
   /plugin install slicenv --marketplace arximus88/slicenv
   ```

   In claude.ai: Customize → Plugins. The plugin brings the Slicenv connector with it. To add only the connector: Customize → Connectors → Add custom connector, address `https://mcp.slicenv.borys.app/mcp`.
2. In Slicenv open Settings (Ctrl+,) → **Claude and other AI** → **Claude 3D Builds** and turn the connection on.
3. Click **Connect** in Claude. A sign-in page opens and asks for a code. In Slicenv click **Get a code** and type it on that page.
4. Slicenv shows who asks for access and a two-digit number. If the page shows the same number, choose what Claude may do and click **Allow**. **View and slice** changes nothing in your project; **View, slice and edit** also lets Claude add models, move parts and change settings. You can switch **Allow editing from the chat** on or off later for each connection.

The code works once and for five minutes. Enter it only on `mcp.slicenv.borys.app`, never in a chat, and do not give it to anyone. **Disconnect** in the same place in Slicenv ends the access at once.

Slicenv has to be running while Claude works with it. To let it work with the window closed, turn on **Keep running in the background when the window is closed** (Linux and Windows).

## Try it

- "Send this model to Slicenv, put the lid on a second plate and slice both."
- "Make the lid 2 mm thicker and replace only it."
- "Look at the first layer in Slicenv and tell me whether the hinge parts are separate."

## Your own server

If you prefer not to use the shared server, you can run the same relay in your own Cloudflare account and add it as a custom connector with an API key: see [docs/RELAY.md](https://github.com/arximus88/slicenv/blob/main/docs/RELAY.md) (in Ukrainian).

## Privacy

The plugin itself stores and sends nothing. Through the connector Claude sees the open project (object names, sizes, pictures of the plate, profile names, numeric settings, slicing results) and sends the model file. All of it passes through the Slicenv relay server, which forwards it and does not store it. Whoever runs the server could technically see that traffic. File paths, printer details and custom G-code are not shared.

[Privacy policy](https://slicenv.borys.app/privacy)
