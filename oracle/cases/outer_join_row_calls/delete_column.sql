delete from payments p where p.label is not null returning p.label as value
