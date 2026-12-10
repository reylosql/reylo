update docs set d = null where id = 1 returning (select jsonb_build_object('x', old.d, 'y', new.d, 'n', count(*)) from other e join other f on f.a = old.d) as j
