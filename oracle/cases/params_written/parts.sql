update contacts
set tags[1] = :tag, labels[1] = :label, info.label = :field
where id = :id returning id
