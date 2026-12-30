select o.id, c.doc from posts o join lateral (select any_value(u.name) as note, json_object('note', o.note) as doc from users u where u.id = o.user_id group by u.id having note is not null) c on true
