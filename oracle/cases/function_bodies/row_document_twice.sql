select w.id, w.doc from doc_rows_of(:post, :unused) w where w.id > :min
