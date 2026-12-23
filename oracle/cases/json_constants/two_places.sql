select case when id = 1 then jsonb_build_object('kind', 'card', 'label', 'Card', 'at', 1) else jsonb_build_object('kind', 'bank', 'label', 'Bank', 'at', 2) end as doc from payment
