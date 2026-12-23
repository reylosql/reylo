select case when id > 1 then json_object('s', status) else json_object('s', 'n/a') end as doc from orders
