//! Calls whose whole work is done on Roblox's servers, with no answer to give
//! here: the generation of models, meshes and text, uploads, places made from
//! templates, ratings and account links. Each ends at once, as its
//! documentation says for a failure: it throws, or returns the failing item of
//! its result type. Output has one line for each function a game tries.
//! (The generation, moderation and upload services take an experience's own
//! server or a signed-in client; the public documentation gives no route.)
use super::*;

pub const LUA_METHODS: &[(&str, &str)] = &[
    ("GenerateMeshAsync", "GenerationService"),
    ("GenerateModelAsync", "GenerationService"),
    ("GetGenerationBalanceAsync", "GenerationService"),
    ("GetGenerationDetailsAsync", "GenerationService"),
    ("GetGenerationModelSchemaAsync", "GenerationService"),
    ("GetModelGenerationStatus", "GenerationService"),
    ("ListGenerationModelsAsync", "GenerationService"),
    ("LoadModelGenerationResultAsync", "GenerationService"),
    ("StartModelGenerationAsync", "GenerationService"),
    ("CreatePlaceAsync", "AssetService"),
    ("SavePlaceAsync", "AssetService"),
    ("CreatePlatformContentAsync", "AssetService"),
    ("PromptCreatePlatformContentAsync", "AssetService"),
    ("CreateReviewableContentAsync", "ModerationService"),
    ("CanPromptAccountLinkAsync", "AuthService"),
    ("PromptAccountLinkAsync", "AuthService"),
    ("PromptRateExperienceAsync", "SocialService"),
    ("PromptCaptureGalleryPermissionAsync", "CaptureService"),
    ("StartUploadCaptureAsync", "CaptureService"),
    ("UploadCaptureAsync", "CaptureService"),
    ("RegisterDisclosureButton", "AdService"),
    ("RegisterImpressionSource", "AdService"),
    ("CreateUserNotificationAsync", "OpenCloudApiV1"),
];

pub fn install(lua: &Lua) -> mlua::Result<()> {
    lua.load(SOURCE).set_name("=roblox_editor.web_social.cloud").exec()
}

const SOURCE: &str = r#"
local M=__rs_lua_methods
local said={}
local function say(name,text)
    if not said[name] then said[name]=true;warn(name..' '..text) end
end
local function server() return game:GetService('RunService'):IsServer() end
local function need(value,index) if value==nil then error('Argument '..index..' missing or nil',0) end end
local function cast(value,index,kind,name)
    need(value,index)
    if type(value)~=kind then error('Unable to cast value to '..name,0) end
end
local function instance(value,index,class)
    need(value,index)
    if typeof(value)~='Instance' and typeof(value)~='Object' or not value:IsA(class) then error('Unable to cast value to '..class,0) end
end
-- Throws `message` as the service would, after a yield.
local function fail(name,message)
    say(name,"needs Roblox's servers, which this test does not reach. It fails here.")
    task.wait()
    error(message,0)
end
-- (creator docs, GenerateMeshAsync, "Error codes")
local SERVER_ERROR='Internal server error'
M.GenerateMeshAsync=function(_,inputs,player,options)
    cast(inputs,1,'table','Dictionary');instance(player,2,'Player');cast(options,3,'table','Dictionary')
    if not server() then error('Mesh generation should only be called from the server.',0) end
    fail('GenerationService:GenerateMeshAsync',SERVER_ERROR)
end
M.GenerateModelAsync=function(_,inputs,schema)
    cast(inputs,1,'table','Dictionary');cast(schema,2,'table','Dictionary')
    if not server() then error('Model generation should only be called from the server.',0) end
    fail('GenerationService:GenerateModelAsync',SERVER_ERROR)
end
for _,name in {'GetGenerationBalanceAsync','GetGenerationDetailsAsync','GetGenerationModelSchemaAsync','ListGenerationModelsAsync','StartModelGenerationAsync'} do
    M[name]=function() fail('GenerationService:'..name,SERVER_ERROR) end
end
-- (only the session's own jobs are known, and none can start)
M.GetModelGenerationStatus=function(_,job) need(job,1);error('No model generation job matches '..tostring(job),0) end
M.LoadModelGenerationResultAsync=M.GetModelGenerationStatus
M.CreatePlaceAsync=function(_,name,template)
    need(name,1);need(template,2)
    if not server() then error('CreatePlaceAsync can only be called from a server script, aborting create function',0) end
    fail('AssetService:CreatePlaceAsync','HTTP unknown error (HttpError: ConnectFail)')
end
M.SavePlaceAsync=function() fail('AssetService:SavePlaceAsync','HTTP unknown error (HttpError: ConnectFail)') end
M.CreatePlatformContentAsync=function(_,object,kind)
    need(object,1);need(kind,2)
    fail('AssetService:CreatePlatformContentAsync','HTTP unknown error (HttpError: ConnectFail)')
end
M.PromptCreatePlatformContentAsync=function(_,player,object,kind)
    instance(player,1,'Player');need(object,2);need(kind,3)
    if not server() then error('AssetService::PromptCreatePlatformContentAsync can only be called from a server script.',0) end
    say('AssetService:PromptCreatePlatformContentAsync',"needs Roblox's servers, which this test does not reach. Its result is UploadFailed.")
    task.wait()
    return Enum.PromptCreatePlatformContentResult.UploadFailed,nil
end
-- (only experiences on Roblox's list may call it, and it throws for others)
M.CreateReviewableContentAsync=function(_,config)
    cast(config,1,'table','Dictionary')
    if not server() then error('CreateReviewableContentAsync() can only be called on the server',0) end
    fail('ModerationService:CreateReviewableContentAsync','This experience is not permitted to use CreateReviewableContentAsync')
end
M.CanPromptAccountLinkAsync=function() task.wait();return Enum.AccountLinkAvailability.DeviceIneligible end
M.PromptAccountLinkAsync=function(_,url)
    need(url,1)
    say('AuthService:PromptAccountLinkAsync',"needs a Roblox account. Its result is DeviceIneligible.")
    task.wait()
    return Enum.PromptAccountLinkResult.DeviceIneligible
end
M.PromptRateExperienceAsync=function()
    if server() and not game:GetService('RunService'):IsClient() then error('PromptRateExperienceAsync can only be called on the client',0) end
    say('SocialService:PromptRateExperienceAsync',"shows no prompt in a test. Its result is NotAllowed.")
    task.wait()
    return Enum.ExperienceRatingResult.NotAllowed
end
-- A test has no gallery and no player to ask, so the permission is not given
-- and an upload answers what it does without it.
M.PromptCaptureGalleryPermissionAsync=function(_,permission)
    need(permission,1)
    if server() and not game:GetService('RunService'):IsClient() then error('PromptCaptureGalleryPermissionAsync can only be called on the client',0) end
    say('CaptureService:PromptCaptureGalleryPermissionAsync','has no gallery to open in a test. It returns false, as for a player who refuses.')
    task.wait()
    return false
end
local function upload(_,capture)
    instance(capture,1,'Capture')
    if server() and not game:GetService('RunService'):IsClient() then error('Captures can only be uploaded on the client',0) end
    task.wait()
    return Enum.UploadCaptureResult.NeedPermission,nil
end
-- (campaigns come from Roblox: no player of a test is eligible for one)
for name,class in {RegisterDisclosureButton='GuiButton',RegisterImpressionSource='Instance'} do
    M[name]=function(_,source,placement)
        instance(source,1,class);need(placement,2)
        if not game:GetService('RunService'):IsClient() then error(name..' can only be called on the client',0) end
        say('AdService:'..name,"needs an ad campaign from Roblox's servers. It fails here.")
        error('The local player is not eligible for ad integration '..tostring(placement),0)
    end
end
-- (creator docs: it always errors with these words)
M.CreateUserNotificationAsync=function() error('API CreateUserNotificationAsync is not enabled.',0) end
M.UploadCaptureAsync=upload
M.StartUploadCaptureAsync=upload
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{RunMode, Runtime};
    use rbx_dom_weak::InstanceBuilder;
    use roblox_editor_core::doc::Document;

    /// Every call ends, with its documented failure, and warns once.
    #[test]
    fn calls_that_need_roblox_end_and_say_so_once() {
        let mut d = Document::new_place();
        let parent = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
        let source = r#"
            local g = game:GetService("GenerationService")
            local function fails(words, f, ...)
                local ok, err = pcall(f, ...)
                assert(not ok and string.find(tostring(err), words, 1, true), tostring(err))
            end
            fails("Argument 1", g.GenerateModelAsync, g)
            fails("Internal server error", g.GenerateModelAsync, g, { TextPrompt = "a chair" }, {})
            fails("Internal server error", g.GenerateModelAsync, g, { TextPrompt = "a chair" }, {})
            fails("No model generation job", g.GetModelGenerationStatus, g, "x")
            local m = game:GetService("ModerationService")
            fails("not permitted", m.CreateReviewableContentAsync, m, {})
            assert(game:GetService("AuthService"):CanPromptAccountLinkAsync() == Enum.AccountLinkAvailability.DeviceIneligible)
            shared.ok = true
        "#;
        let script = d.dom.insert(parent, InstanceBuilder::new("Script").with_property("Source", source.to_string()));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        for _ in 0..30 {
            rt.step(0.016);
        }
        let out = rt.world_mut().unwrap().output.clone();
        assert!(rt.lua.load("return shared.ok == true").eval::<bool>().unwrap(), "{out:?}");
        assert_eq!(out.iter().filter(|(_, t)| t.contains("GenerateModelAsync needs")).count(), 1, "{out:?}");
    }
}
