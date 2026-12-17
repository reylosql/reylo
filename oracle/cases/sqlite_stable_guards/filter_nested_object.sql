select json_object('items', json_group_array(json_object('v', v)) filter (where v is not null)) as doc from bb
