with nx as (select 1 from ss left join t4 on t4.id = ss.id) insert into t4 (id, a, short) select id, 'v', 1 from ss on conflict (id) do update set b = excluded.b returning *
