delete from docs where id = 2 returning (select jsonb_build_object('x', docs.d) from other e join other f on f.a = docs.d having true) as j
