with recursive n as (select 1 as v union all select v + 1 from n where v < 2) select a.id, n.v from add_item(:sku, :qty) a, n
