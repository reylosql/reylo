select (select jsonb_build_object('xs', jsonb_agg_strict(i.id)) from items i where false) as strict_doc, (select jsonb_build_object('xs', json_arrayagg(i.id)) from items i where false) as sql_doc
