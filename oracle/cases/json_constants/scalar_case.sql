select jsonb_build_object('size', case when id = 1 then 'small' when id = 2 then 'large' end, 'state', case when id = 1 then 'on' else note end) as doc from payment
