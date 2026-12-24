select i.x, a.id from i left join add_item(:sku, :qty) a on i.x = 1
