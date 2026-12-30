with kept as (update events set note = 'seen' where id = :id returning id, kind) select jsonb_build_object('event', k, 'id', k.id) as doc from kept k
