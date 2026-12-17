select p.id from (orders o join payments p on p.id is not null) as p(oid, ocid, pid, pcid, id, lbl)
