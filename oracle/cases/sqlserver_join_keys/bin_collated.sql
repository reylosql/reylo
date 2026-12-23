select o.id, a.owner_id from ord o join account a on a.bin collate Latin1_General_CI_AS = o.tag where o.id = :id
