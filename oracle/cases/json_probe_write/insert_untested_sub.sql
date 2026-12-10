insert into nothing values (5, null) returning (select jsonb_build_object('x', nothing.a, 'n', count(*)) from other e join other f on f.a = nothing.a) as j
