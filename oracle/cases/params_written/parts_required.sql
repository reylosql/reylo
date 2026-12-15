update contacts
set tags[1] = :casted::text, labels[1] = :both, name = :both,
    info.code = :code, codes[1] = :item, checked[1] = :checked
where id = 1 returning id
