local adminUrl = GetConvar('fivem_origin_admin_url', '')
local adminToken = GetConvar('fivem_origin_admin_token', '')
local debounceMs = GetConvarInt('fivem_origin_debounce_ms', 3000)
local bootGraceMs = GetConvarInt('fivem_origin_boot_grace_ms', 60000)
local purgeOnBoot = GetConvar('fivem_origin_purge_on_boot', 'true') == 'true'
local ignored = {}
for name in GetConvar('fivem_origin_ignore', ''):gmatch('[^,%s]+') do
    ignored[name] = true
end

local selfName = GetCurrentResourceName()
local startedAt = GetGameTimer()
local pending = {}
local flushScheduled = false
local purgeAllPending = false

local function log(message)
    print(('[fivem-origin] %s'):format(message))
end

local function configured()
    return adminUrl ~= '' and adminToken ~= ''
end

local function send(payload, label, attempt)
    attempt = attempt or 1
    PerformHttpRequest(adminUrl:gsub('/+$', '') .. '/purge', function(status, body)
        if status == 200 then
            local ok, result = pcall(json.decode, body or '')
            if ok and result then
                log(('purged %s: %d local objects, %d cloudflare requests'):format(
                    label, result.local_objects or 0, result.cloudflare_requests or 0))
            else
                log(('purged %s'):format(label))
            end
            return
        end
        log(('purge %s failed (status %s, attempt %d): %s'):format(label, tostring(status), attempt, tostring(body)))
        if attempt < 5 and (status == 0 or status == 429 or status >= 500) then
            SetTimeout(attempt * 15000, function()
                send(payload, label, attempt + 1)
            end)
        end
    end, 'POST', json.encode(payload), {
        ['Content-Type'] = 'application/json',
        ['Authorization'] = 'Bearer ' .. adminToken,
    })
end

local function purgeAll(reason)
    pending = {}
    send({ all = true }, 'all (' .. reason .. ')')
end

local function flush()
    flushScheduled = false
    if purgeAllPending then
        purgeAllPending = false
        purgeAll('manual')
        return
    end
    local list = {}
    for name in pairs(pending) do
        list[#list + 1] = name
    end
    pending = {}
    if #list > 0 then
        table.sort(list)
        send({ resources = list }, table.concat(list, ', '))
    end
end

local function schedule()
    if not flushScheduled then
        flushScheduled = true
        SetTimeout(debounceMs, flush)
    end
end

AddEventHandler('onResourceStart', function(name)
    if name == selfName or ignored[name] or not configured() then
        return
    end
    if GetGameTimer() - startedAt < bootGraceMs then
        return
    end
    pending[name] = true
    schedule()
end)

RegisterCommand('originpurge', function(source, args)
    if source ~= 0 then
        return
    end
    if not configured() then
        log('set fivem_origin_admin_url and fivem_origin_admin_token first')
        return
    end
    if #args == 0 or args[1] == 'all' then
        purgeAllPending = true
    else
        for _, name in ipairs(args) do
            pending[name] = true
        end
    end
    schedule()
end, true)

CreateThread(function()
    if not configured() then
        log('not configured, automatic purge disabled')
        return
    end
    if purgeOnBoot then
        Wait(bootGraceMs)
        purgeAll('boot')
    end
end)
