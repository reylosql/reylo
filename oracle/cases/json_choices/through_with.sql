with picked as (select case when id > 1 then jsonb_build_object('n', id) else jsonb_build_array(tag) end as doc from item) select doc from picked
