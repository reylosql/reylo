with items as (select 1 as one) select a.id, items.one from add_item(:sku, :qty) a, items
