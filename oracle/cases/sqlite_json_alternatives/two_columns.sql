select case when kind = 'a' then json_object('kind', 'a', 'data', json(payload)) else json_object('kind', 'b', 'data', json(extra)) end as doc from event
