OPEN {name} IN ROBLOX STUDIO

Windows
1. Right-click the ZIP, choose "Extract All" and open the extracted folder.
2. Run "Open in Roblox Studio". If asked, choose Y or N for the optional
   material preview plugin. If the launcher asks you to open Studio, open
   it to Home and leave the place closed.
3. The launcher checks the files in the kit and in the active Studio version.
   Studio may first appear on Home to finish updating. Wait for the VERIFIED
   line before opening the place. The launcher normally opens it for you.
4. Check Output in Studio. If the [NexaAssets] line reports failed files,
   close this copy of the place without saving. Keep Studio on Home and
   repeat step 2. If the error remains, send the VERIFIED and [NexaAssets]
   lines with your Windows username removed.

If Windows or your company does not allow the file to run, do it by hand: open
the folder of Roblox Studio (right-click its shortcut, "Open file location"; the
right folder holds RobloxStudioBeta.exe), make a folder nexa in its folder
content and copy everything from nexa\files of this ZIP into it. For the plugin
copy nexa\NexaAssetPreview.rbxmx into %LOCALAPPDATA%\Roblox\Plugins. Then open
{name}.

Mac (we have not tried this)
1. Unpack the ZIP. In Finder, right-click RobloxStudio in Applications and
   choose "Show Package Contents".
2. In Contents/Resources/content, make a folder named nexa. Copy everything
   from nexa/files of this ZIP into it.
3. For full materials while you edit, copy nexa/NexaAssetPreview.rbxmx into
   Documents/Roblox/Plugins.
4. Open {name}.
macOS may ask first or refuse, because this adds files inside the app. To undo
it, delete the folder nexa and the plugin file.

WHAT IT DOES
The place uses {files} files: models, pictures and sounds. Roblox does not have
them, so Studio has to find them on this computer. "Open in Roblox Studio"
copies them into the folder content\nexa of Roblox Studio next to the running
RobloxStudioBeta.exe. This requires write access to its content folder. It
does not replace Roblox files or upload anything.

Materials: Roblox Studio does not show the full materials of such files by
itself, only a plain colour picture on each model. A script in the place is meant
to build the full materials when you press Play, and the plugin NexaAssetPreview
while you edit. It is installed only if you say yes, into the folder
Roblox\Plugins of your account, and it changes only places made by Nexa.
In every place it adds a button, which does nothing until you click it. The
materials are built new each time: changes to them are not saved.

"Remove from Roblox Studio" deletes the copied files and the plugin again, for
every Nexa place, and lists the folders. If you use Studio from another folder,
start it, then run Remove again, or delete content\nexa there.

GOOD TO KNOW
- Save and close this place before you open it again. Save your own version under
  another name: a newer ZIP in the same folder replaces the place file.
- A Roblox Studio update brings a new, empty folder. So open the place with
  "Open in Roblox Studio" every time, not with a double-click on the place.
- Only computers with these files show them. For a published game, upload the
  models, pictures, sounds and animations to Roblox first.
  ServerStorage.NexaAssets lists every file and has room for its uploaded ID.
  The full materials also need ReplicatedStorage.NexaMaterials and the setting
  "Enable Mesh / Image APIs" of the game; without it the plain colours stay.
- Roblox plays animations that are stored in a place only in Studio, after you
  press Play.
{notes}
