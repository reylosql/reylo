select g.note, g.id, a.id as a from get_item(:id) g, add_item(:sku) a
