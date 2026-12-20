select cast(json_objectagg(tag, cost) as json) as totals from items
