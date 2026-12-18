with c as (select d.id, d.body from docs d) select jsonb_agg_strict(c.body order by c.id) as bodies from c
