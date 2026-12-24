with i as (select 1 as x) select a.id, i.x from add_with(:sku) a, i
