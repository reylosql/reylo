select o.j from docs p left join other q on q.a = p.d cross join lateral (select jsonb_build_object('qs', jsonb_agg(jsonb_build_object('q', to_jsonb(q), 'e', e.id))) as j from other e) o
