select jsonb_agg(case when i.ok then jsonb_build_object('id', i.id) else to_jsonb(i) end) over (partition by i.tag order by i.id) as docs from item i
