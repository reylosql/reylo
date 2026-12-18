select coalesce(json_arrayagg(e.cost returning jsonb), '[1]') as costs from empty_items e
