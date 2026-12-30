select u.id, coalesce(t.by_title, json_object()) as totals, json_object('totals', coalesce(t.by_title, json_object())) as inside from users u left join totals t on t.user_id = u.id
