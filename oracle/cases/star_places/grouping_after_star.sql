select t.*, d.inserted_at from (select 1 as a, 2 as b) t, dags d group by grouping sets ((t.a, t.b, 3), ())
