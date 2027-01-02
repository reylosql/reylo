select :total::decimal(6, 2) as total, :at::datetime(3) as at, :bare::datetime as bare, :span::time(1) as span, cast(:joined as year) as joined
