insert into payments (id, status, kind, tries) select id + 100, status, kind, tries from payments where status = :s returning id
