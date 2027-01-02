update top (:n) orders set status = 'paid' output inserted.id, deleted.status where status = 'open'
