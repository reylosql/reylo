select json_array(with x as (select i.tag from items i) select x.tag from x) as tags
