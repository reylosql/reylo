select json_group_array(json_object('status', o.status)) as docs from orders o
