select rowid as id, snippet(notes) as excerpt from notes where notes match :q
