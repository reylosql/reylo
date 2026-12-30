with w as (select id, status, tier from orgs where status = 'live') select w.status, w.tier, json_object('status', w.status, 'tier', w.tier) as doc from w where w.tier = 'paid'
