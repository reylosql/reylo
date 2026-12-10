update docs set a = a where id = 2 returning (select jsonb_build_object('x', docs.d, 'n', count(*)) from other e join other f on f.a = docs.d) as j
