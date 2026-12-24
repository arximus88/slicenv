# Slicenv for Claude

Send a 3D model from a Claude chat to [Slicenv](https://slicenv.borys.app) on your computer. Claude exports the model, uploads it, lays the parts out on plates, sets the print settings you ask for, looks at the render, slices it and tells you the time, the filament and the warnings. When you change one part, it replaces only that part: the rest of the layout and your settings stay. You review the settings and start the print yourself: Claude has no printer commands.

## Set up

1. In Slicenv open Settings (Ctrl+,) → **Claude and other AI** → **Claude on the web**, enter the address of your relay and turn the connection on. Turn on **Allow editing from the chat** if Claude should add models, move parts or change settings.
2. In claude.ai open Customize → Connectors → Add custom connector. Paste the **Connector URL** from Slicenv, set **Sign-in method** to **API key** and **Send as** to **Authorization: Bearer**, and paste the **Token** copied from Slicenv. Claude adds the word `Bearer` itself.
3. Upload this plugin: zip the folder, then Customize → Plugins → Add → Upload plugin.

The connector is added separately because its address and token are yours: a plugin's files go to everyone who installs it, so they must not contain a token. Do not paste the token into a chat.

Then ask, for example: "Send this model to Slicenv, put the lid on a second plate and slice both", and later: "Make the lid 2 mm thicker and replace only it."

## Data

The plugin itself stores and sends nothing. Through the connector Claude sees the open project (object names, sizes, pictures of the plate, profile names, numeric settings, slicing results) and sends the model file. All of it passes through your relay, which does not store it. File paths, printer details and custom G-code are not shared.
