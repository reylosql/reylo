select case when kind = 'a' then json_object('kind', 'a', 'data', payload) else json_object('kind', 'b', 'data', extra) end as doc from event
