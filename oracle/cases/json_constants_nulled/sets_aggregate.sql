select jsonb_agg(jsonb_build_object('k', case when id = 1 then 'x' end)) as docs from payment group by grouping sets ((kind), ())
