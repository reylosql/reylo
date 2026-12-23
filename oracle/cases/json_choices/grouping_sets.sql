select case when tag is null then jsonb_build_object('all', count(*)) else jsonb_build_object('tag', tag, 'n', count(*)) end as doc from item group by rollup (tag)
