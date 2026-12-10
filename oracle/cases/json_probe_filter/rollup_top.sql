select docs.a, jsonb_build_object('xs', jsonb_agg(docs.d) filter (where docs.d is not null), 'k', docs.a) as j from docs group by rollup (docs.a)
