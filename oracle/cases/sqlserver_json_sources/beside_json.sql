select json_array(o.total, json_query(o.meta)) as list, json_array(o.total, json_query(o.meta) null on null) as pair from orders o
