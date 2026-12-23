select x.o from m left join lateral (select jsonb_build_object('n', m.x) as o limit :n) x on true
