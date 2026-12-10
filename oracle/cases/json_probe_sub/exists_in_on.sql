select (select jsonb_build_object('x', p.d) from other e join other f on exists (select 1 where p.d is not null) limit 1) as j from docs p
