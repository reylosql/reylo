select json_group_array(s -> '$.k') filter (where s -> '$.k' is not null) as doc from bb where json_valid(s)
