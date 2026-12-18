namespace EyeGuard
{
    internal static class MeshDefaults
    {
        /// <summary>
        /// The ServiceUrl output of the deployed stack (infra/deploy.ps1). While it is empty, EyeGuard cannot
        /// heartbeat and the opt-in reports that no server is configured.
        /// </summary>
        public const string ServerUrl = "https://bu3tczahg2vfhiol75h6sg2ks40exugj.lambda-url.us-east-1.on.aws/";

        public const string Platform = "windows";
    }
}
