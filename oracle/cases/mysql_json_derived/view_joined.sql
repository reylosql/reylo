select u.id, t.by_title, json_object('t', t.by_title) as doc from users u left join totals t on t.user_id = u.id
