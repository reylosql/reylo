select coalesce(json_objectagg(tag, cost), json_array()) as list, coalesce(json_objectagg(tag, cost), json_object('a', 1)) as filled from empty_items
