select case when extra is not null and qty > 1 then json_object('kind', 'a', 'data', json(extra), 'n', 0) else json_object('kind', 'b', 'data', json(extra), 'n', qty) end as doc from event
