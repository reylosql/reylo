select case when id = 1 then json_object('state', 'on', 'id', id) else json_object('state', 'off', 'id', id) end as doc from payment
