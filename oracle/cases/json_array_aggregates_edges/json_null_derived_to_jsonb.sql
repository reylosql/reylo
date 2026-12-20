select jsonb_agg_strict(s.j) as js from (select to_jsonb(d.raw) as j from docs d) s
