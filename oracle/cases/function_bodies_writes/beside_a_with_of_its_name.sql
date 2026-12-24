with gone as (select 1 as x) select g.id, gone.x, a.id as a from get_item(:id) g, archive_item(1) a, gone
