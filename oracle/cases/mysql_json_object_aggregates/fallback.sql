select coalesce(json_objectagg(tag, cost), json_object()) as totals, ifnull(json_objectagg(tag, cost), cast('{}' as json)) as casted from empty_items
