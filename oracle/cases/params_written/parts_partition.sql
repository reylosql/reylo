update shelves
set tags[1] = :tag, labels[1] = :label, codes[1] = :code, info.label = :field
where id = 1
