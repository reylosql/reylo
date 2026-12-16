select coalesce(json_objectagg(tag, cost), '{}') as text_default, ifnull(json_objectagg(tag, cost), cast('{}' as json)) as json_default from items
