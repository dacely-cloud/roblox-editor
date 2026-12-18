task.wait(4)
local V=require(game.ReplicatedStorage.Vehicle)
local p=game.Players:GetPlayers()[1]
local count=0
for _,c in workspace:GetDescendants() do if c:IsA("Humanoid") then count+=1 end end
print("PROBE",count,#V.active)
local car=V.active[1]
local h=p.Character:FindFirstChildOfClass("Humanoid")
car.seat:Sit(h)
while task.wait(1) do
    car.hands={throttle=0.7,steer=0.15}
    print("DRIVE",car.mode,car.chassis.Position)
end
