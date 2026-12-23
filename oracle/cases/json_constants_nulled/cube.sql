select jsonb_build_object('k', case when kind = 'card' then 'c' else 'b' end, 'n', count(*), 'fixed', 'x') as doc from payment group by cube (case when kind = 'card' then 'c' else 'b' end)
