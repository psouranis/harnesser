import unittest
from parse import parse_rows


class Parse(unittest.TestCase):
    def test_headers_and_values(self):
        rows = parse_rows("name;age\nada;36\nalan;41\n")
        self.assertEqual(rows, [{"name": "ada", "age": "36"}, {"name": "alan", "age": "41"}])

    def test_quoted_values(self):
        rows = parse_rows('name;note\n"ada";"a; b"\n')
        self.assertEqual(rows, [{"name": "ada", "note": "a; b"}])

    def test_blank_lines_skipped(self):
        self.assertEqual(parse_rows("a;b\n\n1;2\n"), [{"a": "1", "b": "2"}])


if __name__ == "__main__":
    unittest.main()
