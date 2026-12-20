with d as (delete from tw where id = 1 returning *) select jsonb_build_object('q', d.qty) as doc from d
