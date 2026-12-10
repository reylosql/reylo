select o.j from docs p left join other q on q.a = p.d cross join lateral (select jsonb_build_object('q', to_jsonb(q)) as j, count(*) as c from other e join other f on q.id is not null) o
