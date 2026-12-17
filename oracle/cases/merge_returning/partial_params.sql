merge into documents d using other s on d.id = s.id
when matched then update set doc['status'] = :edited
when not matched then insert (id, doc['status']) values (s.id, :added)
returning d.doc
