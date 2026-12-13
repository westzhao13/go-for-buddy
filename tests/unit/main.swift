import Darwin
import Foundation

@main
struct UnitTests {
    static func main() {
        ConfigStoreTests.run()
        PathsMigrationTests.run()
        CredentialStoreTests.run()
        HTTPParseTests.run()
        ProxyRoutingTests.run()
        StreamDetectTests.run()
        ProbeCacheTests.run()
        SensitiveDataTests.run()
        WorkBuddyAdapterTests.run()
        StatusIconTests.run()
        UsageClientTests.run()
        UpdateCheckTests.run()
        UpdaterTests.run()

        if Assert.failures.isEmpty {
            print("✅ unit tests passed")
            exit(0)
        }

        print("❌ unit tests failed:")
        for failure in Assert.failures {
            print("  - \(failure)")
        }
        exit(1)
    }
}
