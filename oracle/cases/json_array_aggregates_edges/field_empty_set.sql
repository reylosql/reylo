select (select json_object('ids': json_arrayagg(id)) from items
        order by ('{}'::jsonb).jsonb_object_keys) as doc
