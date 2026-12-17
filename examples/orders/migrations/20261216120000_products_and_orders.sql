CREATE TABLE products (
  sku TEXT PRIMARY KEY,
  -- In cents.
  price INTEGER NOT NULL CHECK (price >= 0)
) STRICT;

CREATE TABLE orders (
  id INTEGER PRIMARY KEY,
  sku TEXT NOT NULL REFERENCES products,
  quantity INTEGER NOT NULL,
  -- What was agreed, even if the product has another price later.
  total INTEGER NOT NULL
) STRICT;

INSERT INTO products (sku, price) VALUES ('A1', 250), ('B2', 1200);
