select i.id as i, a.id as a from items i, add_item(i.sku || 'x', 1) a
