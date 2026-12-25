OPEN {name} IN ROBLOX STUDIO

"Open in Roblox Studio" copies the files of this place into Roblox Studio's
folder content\nexa on this computer and then opens the place.

This ZIP is new, and we have not yet seen it work completely in the real Roblox
Studio. Models, pictures, sounds or animations may be missing there. If so,
please send us the line that starts with [NexaAssets] in Studio's Output window.

Windows
1. Unpack the whole ZIP: right-click it and choose "Extract All".
2. Double-click "Open in Roblox Studio". Windows may ask whether to run it,
   because the file comes from the internet.
3. It asks whether to install a small Nexa plugin. Type Y or N.
4. Leave its window open until it says READY.

Mac
1. Unpack the ZIP. In Finder, right-click RobloxStudio in Applications and
   choose "Show Package Contents".
2. In Contents/Resources/content, make a folder named nexa. Copy everything
   from nexa/files of this ZIP into it.
3. For full materials while you edit, copy nexa/NexaAssetPreview.rbxmx into
   Documents/Roblox/Plugins.
4. Open {name}.

WHAT IT DOES
The place uses {files} files: models, pictures and sounds. Roblox does not have
them, so Studio has to find them on this computer. "Open in Roblox Studio"
copies them into the folder content\nexa of Roblox Studio and then opens the
place. It needs no administrator rights, changes no file of Roblox and uploads
nothing.

Materials: Roblox Studio does not show the full materials of such files by
itself, only a plain colour picture on each model. A script in the place builds
the full materials when you press Play. The plugin NexaAssetPreview does the
same while you edit. It is installed only if you say yes, into the folder
Roblox\Plugins of your account, and it changes only places made by Nexa.

"Remove from Roblox Studio" deletes the copied files and the plugin again, for
every Nexa place.

GOOD TO KNOW
- A Roblox Studio update brings a new, empty folder. So open the place with
  "Open in Roblox Studio" every time, not with a double-click on the place.
- Only computers with these files show them. For a published game, upload the
  models, pictures, sounds and animations to Roblox first.
  ServerStorage.NexaAssets lists every file and has room for its uploaded ID.
- Roblox plays animations that are stored in a place only in Studio, after you
  press Play.
- If models stay empty: the place that came beside this ZIP carries its files
  inside, and its scripts try to rebuild them when you press Play.
{notes}
