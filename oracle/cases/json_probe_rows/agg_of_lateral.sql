select jsonb_agg(o.j) as js from docs p left join other q on q.a = p.d cross join lateral (select jsonb_build_object('q', to_jsonb(q)) as j from other e) o
