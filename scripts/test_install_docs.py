"""docs/INSTALL.md's native macOS steps download the frontend the Dockerfile pins."""
import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent


class NativeFrontendPinTests(unittest.TestCase):
    def test_install_doc_matches_dockerfile_pin(self):
        dockerfile = (ROOT / "Dockerfile").read_text()
        doc = (ROOT / "docs" / "INSTALL.md").read_text()
        pin = dict(re.findall(r"^ARG (FRONTEND_\w+)=(\S+)$", dockerfile, re.M))
        url = pin["FRONTEND_URL"].replace("${FRONTEND_VERSION}", pin["FRONTEND_VERSION"])
        wheel = url.rsplit("/", 1)[1]
        self.assertIn(f"\ncurl -fsSLO {url}\n", doc)
        self.assertIn(f"{pin['FRONTEND_SHA256']}  {wheel}", doc)
        self.assertIn(f"unzip -q {wheel} ", doc)


if __name__ == "__main__":
    unittest.main()
