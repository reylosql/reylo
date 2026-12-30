select case when extra is not null and qty > 1 then json_build_object('kind', 'a', 'data', extra, 'n', 0) else json_build_object('kind', 'b', 'data', extra, 'n', qty) end as doc from event
