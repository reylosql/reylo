select u.id, coalesce(e.payload, json_object()) as alone, json_object('payload', coalesce(e.payload, json_object())) as inside from users u left join events e on e.user_id = u.id
