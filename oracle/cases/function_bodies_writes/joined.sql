select a.id, i.sku from add_item(:sku, :qty) a join items i on i.id = a.id
