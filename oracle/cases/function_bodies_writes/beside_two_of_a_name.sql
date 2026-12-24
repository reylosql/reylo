select g.id, a.id as a, b.id as b from get_item(:id) g, archive_item(1) a, archive_item(2) b
