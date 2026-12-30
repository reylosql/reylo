select json_arrayagg(case when kind = 'a' then json_object('kind', 'a', 'data', json_array(payload)) else json_object('kind', 'b', 'data', json_array(extra)) end) as docs from event
