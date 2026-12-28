//! OpenShop, ShopEntrypoint and InExperienceShop.
//! Current Studio blocks Robux tile clicks; launchRobuxPackagePurchase also
//! returns before any payment request when IsStudio(). Virtual items use the
//! existing Studio test-purchase controller. Development never accepts a prompt.
use super::*;
pub fn install(lua:&Lua)->mlua::Result<()> {
    let ctx = super::window_context(lua)?;
    ctx.set("server",lua.create_function(|lua,()|Ok(world(lua)?.side==Side::Server))?)?;
    ctx.set("peer",lua.create_function(|lua,()|Ok(world(lua)?.has_peer))?)?;
    ctx.set("log",lua.create_function(|lua,text:String|{world(lua)?.output.push((Level::Warn,text));Ok(())})?)?;
    ctx.set("begin",lua.create_function(|lua,(universe,key):(u64,String)| {
        http::background(lua,move|session,scope|roblox_editor_account::web_social::Read::ShopWidgets{universe,request:key}.fetch_in(&session,&scope).map_err(|e|e.to_string()))
    })?)?;
    ctx.set("poll",lua.globals().get::<mlua::Function>("__ws_poll")?)?;
    let module:Table=lua.load(SOURCE).set_name("=roblox_editor.web_social.shop").call(ctx)?;
    lua.globals().get::<Table>("__rs_lua_methods")?.set("OpenShop",module.get::<mlua::Function>("open")?)?;
    lua.set_named_registry_value("web_social.shop",module)
}
struct ShopBooted(bool);

pub fn step(lua:&Lua)->mlua::Result<()> {
    if lua.app_data_ref::<ShopBooted>().is_some_and(|b| b.0) {
        return Ok(());
    }
    if world(lua)?.side!=Side::Client{return Ok(())}
    let module:Table=lua.named_registry_value("web_social.shop")?;
    let booted: bool = module.get::<mlua::Function>("boot")?.call(())?;
    if booted {
        lua.set_app_data(ShopBooted(true));
    }
    Ok(())
}
pub const SOURCE:&str=r#"
local ctx=...;local module={};local active;local loaded=false;local loading=false;local booted=false
local data={categories={}};local categories={};local items={};local selected='home';local query='';local search_serial=0
local function spawn(f)if ctx.spawn then return ctx.spawn(f)end;task.spawn(f)end
local function wait()if ctx.wait then return ctx.wait()end;return task.wait()end
local function player()return ctx.player and ctx.player()or game:GetService('Players').LocalPlayer end
local function universe()return ctx.universe and ctx.universe()or game.GameId end
local function isplayer(p)return(ctx.isplayer and ctx.isplayer(p))or(typeof(p)=='Instance'and p:IsA('Player'))end
local function request()
    if universe()==0 then return{categories={}}end -- measured SkipShopWidgetsCallInUnpublishedStudio
    local key=ctx.guid and ctx.guid()or game:GetService('HttpService'):GenerateGUID(false)
    if ctx.request then return ctx.request(universe(),key)end
    local token=ctx.begin(universe(),key)
    while true do local done,body,err=ctx.poll(token);if done then if err then error(err,0)end;return game:GetService('HttpService'):JSONDecode(body)end;wait()end
end
local function metadata(id,kind)
    if ctx.metadata then return ctx.metadata(id,kind)end
    return game:GetService('MarketplaceService'):GetProductInfoAsync(tonumber(id),Enum.InfoType[kind])
end
local function owns(id)
    if ctx.owns then return ctx.owns(id)end
    return game:GetService('MarketplaceService'):UserOwnsGamePassAsync(player().UserId,tonumber(id))
end
function module.visible_items()
    local out={};local seen={};local per_category={}
    local ordered=table.clone(items);table.sort(ordered,function(a,b)return a.order<b.order end)
    for _,item in ordered do
        local key=item.kind..':'..item.id
        local match=query~=''and item.kind~='Robux'and string.find(string.lower(item.name),string.lower(query),1,true)~=nil
        if query==''then match=selected=='home'or selected==item.category end
        if match and(query==''or not seen[key])then
            local count=per_category[item.category]or 0
            if query~=''or selected~='home'or count<6 then table.insert(out,item);seen[key]=true;per_category[item.category]=count+1 end
            if query~=''and #out>=50 then break end
        end
    end
    return out
end
local render
function module.close()
    if active then if active.gui then active.gui:Destroy()end;if ctx.destroy then ctx.destroy(active)end;active=nil end
end
function module.select(category)selected=category or'home';query='';if active then render()end end
function module.search(text)
    query=tostring(text or'');if active then render()end
end
function module.buy(item)
    if not active or not item or item.owned then return end
    -- Measured BlockRobuxTileClickInShop=true. The shared launch function's
    -- independent IsStudio guard also returns nil without payment/bonus POST.
    if item.kind=='Robux'then return end
    if ctx.purchase then return ctx.purchase(item.kind,tonumber(item.id),active.player)end
    local marketplace=game:GetService('MarketplaceService')
    if item.kind=='GamePass'then marketplace:PromptGamePassPurchase(active.player,tonumber(item.id))
    elseif item.kind=='Product'then marketplace:PromptProductPurchase(active.player,tonumber(item.id))end
end
render=function()
    local r=active;if not r then return end
    if ctx.present then return ctx.present(r,categories,module.visible_items(),module.close,module.buy)end
    if not r.gui then
        local w=ctx.window('InExperienceShop',560,430);r.gui=w.gui;r.window=w
        w.title('Shop');w.corner('CloseAffordance',module.close)
        local search=w.field('Search','Search',56,36)
        search:GetPropertyChangedSignal('Text'):Connect(function()
            search_serial+=1;local serial=search_serial
            task.delay(.25,function()if serial==search_serial then module.search(search.Text)end end)
        end)
        r.tabs=w.list('Categories',100,0);r.tabs.Size=UDim2.new(1,-40,0,32);r.list=w.list('Items',140,16)
        r.empty=w.text('Empty','',152,48)
        w.show()
    end
    for _,v in r.tabs:GetChildren()do v:Destroy()end
    local all={{id='home',name='Home'}};for _,category in categories do table.insert(all,category)end
    if #categories>0 then for i,category in all do
        r.window.key(r.tabs,'Category'..i,category.name,selected==category.id,function()module.select(category.id)end,{Size=UDim2.fromOffset(100,32),Position=UDim2.fromOffset((i-1)*108,0)})
    end end
    r.tabs.CanvasSize=UDim2.fromOffset(#all*108,0)
    for _,v in r.list:GetChildren()do v:Destroy()end
    local visible=module.visible_items()
    for i,item in visible do
        r.window.key(r.list,'Item'..i,item.name..'\n'..(item.owned and'Owned'or tostring(item.price or'')),false,function()module.buy(item)end,{Size=UDim2.new(1,-8,0,68),Position=UDim2.fromOffset(0,(i-1)*76),TextWrapped=true})
    end
    r.list.CanvasSize=UDim2.fromOffset(0,#visible*76)
    r.empty.Text=#visible>0 and''or loading and'Loading...'or loaded and'Nothing found.'or"The shop can't be loaded here."
end
-- The categories the server answered with, or nil when it gave no good answer.
local function fetch()
    local ok,value=pcall(request)
    if not ok or type(value)~='table'or type(value.categories)~='table'then return nil end
    for _,category in value.categories do
        if type(category)~='table'or type(category.name)~='string'or type(category.items)~='table'then return nil end
        for _,record in category.items do if type(record)~='table'then return nil end end
    end
    return value
end
local function load()
    if loaded or loading then return end;loading=true
    spawn(function()
        local value=fetch()
        if not value then loading=false;render();return end
        data=value;categories={};items={}
        local pending=0;local sequence=0
        for _,category in value.categories do
            if type(category)=='table'and type(category.items)=='table'then
                local cat=tostring(category.id);local supported=false;table.insert(categories,{id=cat,name=tostring(category.name or'')})
                for _,record in category.items do
                    sequence+=1;local position=sequence
                    if record.type=='Robux'then
                        local info=record.info;local price=info and info.price;local currency=price and price.currency
                        if info and type(info.robux)=='number'and type(info.productId)=='number'and type(info.providerProductId)=='string'and price and type(price.amount)=='number'and currency and type(currency.currencySymbol)=='string'then
                            supported=true
                            table.insert(items,{id=tostring(record.id),kind='Robux',category=cat,name=tostring(info.robux)..' Robux',price=currency.currencySymbol..string.format('%.2f',price.amount),source=record,order=position})
                        end
                    elseif record.type=='Product'or record.type=='GamePass'then
                        supported=true
                        pending+=1
                        spawn(function()
                            local success,info=pcall(metadata,record.id,record.type)
                            if success and type(info)=='table'then
                                local id=record.type=='Product'and(info.ProductId or record.id)or record.id
                                local item={id=tostring(id),kind=record.type,category=cat,name=info.DisplayName or info.Name or'',price=info.PriceInRobux,description=info.Description,source=record,order=position}
                                if item.kind=='GamePass'then local ok,owned=pcall(owns,id);item.owned=ok and owned==true end
                                table.insert(items,item)
                            end
                            pending-=1;render()
                        end)
                    end
                end
                if not supported then table.remove(categories,#categories)end
            end
        end
        loaded=true;loading=false;render()
    end)
end
function module.boot()
    if booted then return true end
    if ctx.server()or not player()then return false end
    booted=true
    local function purchased(p,id,was_purchased)
        if p~=player()or not was_purchased then return end
        local function refresh()
            local ok,value=pcall(owns,id)
            if ok and value then for _,item in items do if item.kind=='GamePass'and item.id==tostring(id)then item.owned=true end end;render()end
        end
        if ctx.delay then ctx.delay(.25,refresh)else task.delay(.25,refresh)end
    end
    if ctx.connect then ctx.connect(purchased)else game:GetService('MarketplaceService').PromptGamePassPurchaseFinished:Connect(purchased)end
    load() -- measured EnableShopPrefetch=true, delay0, retries0
    return true
end
local function show(p)
    if active then return end
    active={player=p};selected='home';query='';render();load()
end
function module.open(service,p)
    if p~=nil and not isplayer(p)then
        if typeof(p)~='Instance'then error('Unable to cast value to Object',0)end;p=nil
    end
    if not p then ctx.log('MarketplaceService:OpenShop: player is null.');return end
    if p.UserId<1 then ctx.log('MarketplaceService:OpenShop: cannot open shop for a guest player.');return end
    if not ctx.server()and p~=player()then ctx.log('MarketplaceService:OpenShop: called from a local script, but not called on a local player. Local scripts can only open the shop for the local player.');return end
    if ctx.server()then
        if ctx.peer()then if ctx.send then ctx.send(service,'__shop',p)else __ws_send(service,'__shop',p)end end
    else show(p)end
end
function module.receive(_,sender,p)
    if not ctx.server()and p==player()then show(p)end
end
return module
"#;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shop_prefetch_catalog_cache_search_and_studio_purchase_handoffs()->mlua::Result<()> {
        let lua=Lua::new();lua.globals().set("source",SOURCE)?;
        lua.load(r#"
local p={UserId=1};local jobs={};local reads=0;local products=0;local purchase={};local m;local hook;local owns=false
local function pump()while #jobs>0 do local run=jobs;jobs={};for _,f in run do f()end end end
local ctx={player=function()return p end,universe=function()return 7 end,guid=function()return 'mock'end,
 server=function()return false end,peer=function()return false end,isplayer=function(v)return v==p end,
 spawn=function(f)table.insert(jobs,f)end,connect=function(f)hook=f end,delay=function(_,f)table.insert(jobs,f)end,
 log=function(e)error(e)end,present=function()end,
 request=function(id,key)
  assert(id==7 and key=='mock');reads+=1
  return{categories={{id='c',name='Catalog',items={{id=1,type='GamePass'},{id=2,type='Product'},{id=3,type='Robux',info={robux=500,productId=3,providerProductId='500_Robux',price={amount=4.99,currency={currencySymbol='$'}}}}}}}}
 end,
 metadata=function(id,kind)products+=1;return{Name='Name'..id,DisplayName='Display'..id,ProductId=kind=='Product'and 20 or id,PriceInRobux=10}end,
 owns=function(id)assert(id==1);return owns end,
 purchase=function(kind,id,player)assert(player==p);table.insert(purchase,{kind,id})end}
m=assert(loadstring(source))(ctx)
m.boot();m.boot();pump();assert(reads==1 and products==2)
assert(m.open({},p)==nil);pump()
local items=m.visible_items();assert(#items==3 and items[1].name=='Display1'and items[2].id=='20'and items[3].price=='$4.99')
m.buy(items[3]);assert(#purchase==0) -- both Studio launch guards preclude billing
m.buy(items[1]);m.buy(items[2]);assert(#purchase==2 and purchase[1][1]=='GamePass'and purchase[1][2]==1 and purchase[2][1]=='Product'and purchase[2][2]==20)
m.search('Display');assert(#m.visible_items()==2);m.search('Robux');assert(#m.visible_items()==0)
m.select('c');assert(#m.visible_items()==3)
owns=true;hook(p,1,true);pump();items=m.visible_items();assert(items[1].owned)
m.buy(items[1]);assert(#purchase==2)
m.close();m.open({},p);pump();assert(reads==1 and products==2)
"#).exec()
    }
    #[test]
    fn shop_unpublished_skips_http_and_server_routes_only_to_target()->mlua::Result<()> {
        let lua=Lua::new();lua.globals().set("source",SOURCE)?;
        lua.load(r#"
local p={UserId=1};local other={UserId=2};local guest={UserId=0};local folder={IsA=function()return false end};local logs={};local sends={};local presentations=0;local server=false;local peer=false
local old=typeof;typeof=function(v)if v==folder then return'Instance'end;return old(v)end
local ctx={player=function()return p end,universe=function()return 0 end,server=function()return server end,peer=function()return peer end,
 isplayer=function(v)return v==p or v==other or v==guest end,connect=function()end,spawn=function(f)f()end,
 request=function()error('unpublished Studio must not fetch widgets')end,log=function(v)table.insert(logs,v)end,
 present=function()presentations+=1 end,send=function(_,tag,player)assert(tag=='__shop');table.insert(sends,player)end}
local m=assert(loadstring(source))(ctx)
for _,v in {false,123,'x'}do local ok,e=pcall(m.open,{},v);assert(not ok and tostring(e):find('Unable to cast value to Object',1,true))end
assert(m.open({},folder)==nil and logs[#logs]=='MarketplaceService:OpenShop: player is null.')
m.open({},nil);m.open({},guest);assert(logs[#logs]:find('cannot open shop for a guest player',1,true))
m.open({},other);assert(logs[#logs]:find('not called on a local player',1,true))
m.boot();m.open({},p);assert(#m.visible_items()==0 and presentations>0)
local count=presentations;m.open({},p);assert(presentations==count)
m.close();server=true;m.open({},p);assert(#sends==0)
peer=true;m.open({},p);assert(#sends==1 and sends[1]==p)
server=false;m.receive({},other,other);assert(presentations==count)
m.receive({},other,p);assert(presentations>count)
"#).exec()
    }

    #[test]
    fn shop_step_caches_booted_state_in_app_data() -> mlua::Result<()> {
        use rbx_dom_weak::InstanceBuilder;
        let mut d = roblox_editor_core::doc::Document::new_place();
        let players = d.find_child(d.dom.root_ref(), "Players").unwrap();
        let p = d.dom.insert(
            players,
            InstanceBuilder::new("Player")
                .with_name("Local")
                .with_property("UserId", Variant::Int64(1)),
        );
        d.dom
            .get_by_ref_mut(players)
            .unwrap()
            .properties
            .insert(roblox_editor_core::ukey!("LocalPlayer"), Variant::Ref(p));
        let rt = Runtime::new().map_err(rt_err)?;
        let mut w = World::new(d, RunMode::Play);
        w.side = Side::Client;
        rt.enter(w);
        rt.bind_globals()?;
        assert!(rt.lua.app_data_ref::<ShopBooted>().is_none());
        step(&rt.lua)?;
        assert!(rt.lua.app_data_ref::<ShopBooted>().is_some_and(|b| b.0));
        // Overwrite registry entry to prove subsequent steps short-circuit before touching Lua!
        rt.lua.set_named_registry_value("web_social.shop", Value::Nil)?;
        step(&rt.lua)?;
        rt.leave();
        Ok(())
    }
}
