select o.j from docs p left join other q on q.a = p.d cross join lateral (select jsonb_agg(to_jsonb(q)) filter (where q.id is not null) over () as j from other e where q.id is null having true) o
