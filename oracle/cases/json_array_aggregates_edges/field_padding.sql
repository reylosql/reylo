select json_array(select json_build_object('n', generate_series(1, 2))
                  order by ('{"a":1,"b":2,"c":3}'::jsonb).jsonb_object_keys) as docs
