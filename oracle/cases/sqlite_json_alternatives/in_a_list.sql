select json_group_array(case when kind = 'a' then json_object('kind', 'a', 'data', json_array(json(payload))) else json_object('kind', 'b', 'data', json_array(json(extra))) end) as docs from event
